use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use xray_core::HardwareProfile;
use xray_core::cache::{MesiState, ReplacementPolicy};
use xray_core::pipeline::{SimConfig, SimInspection, simulate_system_with_inspection};
use xray_core::prefetch::PrefetchMode;
use xray_core::probe::run_synthetic_probe;
use xray_core::trace_io::decode_trace;

use crate::asm_guard::{
    AsmFunctionProfile, DriftStatus, evaluate_codegen_drift, extract_asm_function_text,
};
use crate::kernel_runner::{
    KERNELS, KernelSpec, SWEEP_POINTS, SweepRow, benchmark_kernel_pair, compile_binary,
    run_kernel_binary, run_sweep_point,
};
use crate::stats::ComparisonVerdict;

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn mesi_code(m: MesiState) -> &'static str {
    match m {
        MesiState::Invalid => "I",
        MesiState::Shared => "S",
        MesiState::Exclusive => "E",
        MesiState::Modified => "M",
    }
}

pub fn sim_inspection_to_json(insp: &SimInspection) -> String {
    let r = &insp.report;
    let b = &r.breakdown;
    let l1 = r.memory.per_core_l1.first().copied().unwrap_or_default();
    let l2 = r.memory.shared_l2;
    let pf = r.memory.prefetcher;

    let mut out = String::new();
    let _ = write!(
        out,
        concat!(
            "{{",
            "\"total_cycles\":{},",
            "\"ops_executed\":{},",
            "\"ipc\":{:.4},",
            "\"breakdown\":{{\"compute\":{},\"l1\":{},\"l2\":{},\"dram\":{},\"coherence\":{},\"branch\":{}}},",
            "\"l1\":{{\"accesses\":{},\"hits\":{},\"misses\":{},\"miss_rate\":{:.6}}},",
            "\"l2\":{{\"accesses\":{},\"hits\":{},\"misses\":{},\"miss_rate\":{:.6}}},",
            "\"dram_reads\":{},\"dram_writes\":{},",
            "\"coherence_invalidations\":{},\"false_sharing_events\":{},\"true_sharing_events\":{},",
            "\"prefetch\":{{\"issued\":{},\"useful_hits\":{},\"unused_evictions\":{},\"accuracy\":{:.4}}},",
            "\"branches\":{{\"branches\":{},\"hits\":{},\"mispredicts\":{},\"miss_rate\":{:.6}}},",
            "\"l1_sets\":["
        ),
        r.total_cycles,
        r.ops_executed,
        r.ipc(),
        b.compute_cycles,
        b.l1_hit_cycles,
        b.l2_stall_cycles,
        b.dram_stall_cycles,
        b.coherence_stall_cycles,
        b.branch_flush_cycles,
        l1.accesses,
        l1.hits,
        l1.misses,
        l1.miss_rate(),
        l2.accesses,
        l2.hits,
        l2.misses,
        l2.miss_rate(),
        r.memory.dram_reads,
        r.memory.dram_writes,
        r.memory.coherence_invalidations,
        r.memory.false_sharing_events,
        r.memory.true_sharing_events,
        pf.issued,
        pf.useful_hits,
        pf.unused_evictions,
        pf.accuracy(),
        r.branches.branches,
        r.branches.hits,
        r.branches.mispredicts,
        r.branches.miss_rate(),
    );

    for (s_i, (set_idx, slots)) in insp.l1_sets.iter().enumerate() {
        if s_i > 0 {
            out.push(',');
        }
        let _ = write!(out, "{{\"set\":{set_idx},\"ways\":[");
        for (w_i, slot) in slots.iter().enumerate() {
            if w_i > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "{{\"way\":{},\"valid\":{},\"dirty\":{},\"prefetched\":{},\"mesi\":{},\"tag\":\"0x{:x}\"}}",
                slot.way,
                slot.valid,
                slot.dirty,
                slot.prefetched,
                json_escape(mesi_code(slot.mesi)),
                slot.tag
            );
        }
        out.push_str("]}");
    }

    out.push_str("],\"frames\":[");
    for (f_i, fr) in insp.frames.iter().enumerate() {
        if f_i > 0 {
            out.push(',');
        }
        let set_json = match fr.set_idx {
            Some(s) => s.to_string(),
            None => "null".to_string(),
        };
        let _ = write!(
            out,
            "{{\"idx\":{},\"core\":{},\"pc\":\"0x{:x}\",\"op\":{},\"addr\":\"0x{:x}\",\"outcome\":{},\"set\":{},\"cycles\":{},\"breakdown\":{{\"compute\":{},\"l1\":{},\"l2\":{},\"dram\":{},\"coherence\":{},\"branch\":{}}}}}",
            fr.index,
            fr.core_id,
            fr.pc,
            json_escape(fr.op),
            fr.addr_or_target,
            json_escape(fr.outcome),
            set_json,
            fr.total_cycles,
            fr.breakdown.compute_cycles,
            fr.breakdown.l1_hit_cycles,
            fr.breakdown.l2_stall_cycles,
            fr.breakdown.dram_stall_cycles,
            fr.breakdown.coherence_stall_cycles,
            fr.breakdown.branch_flush_cycles
        );
    }
    out.push_str("]}");
    out
}

fn asm_profile_to_json(p: &AsmFunctionProfile) -> String {
    format!(
        "{{\"insns\":{},\"mem\":{},\"simd\":{},\"branches\":{},\"csel\":{}}}",
        p.total_insns, p.mem_ops, p.simd_ops, p.cond_branches, p.cmov_csel_ops
    )
}

fn kernel_metadata(id: &str) -> (&'static str, &'static str, &'static str, &'static str) {
    match id {
        "aos_vs_soa" => (
            "AoS vs SoA Spatial Locality",
            "Contiguous SoA fields achieve 100% cache-line utilization vs 25% for 64B AoS structs.",
            "ParticleAoS (64B stride, 25% used)",
            "ParticlesSoA (8B contiguous)",
        ),
        "matmul_naive_vs_tiled" => (
            "Matrix Multiply: Naive vs 16x16 Tiled",
            "16x16 tiling cuts L2/DRAM misses, but at N=128 on M2's 128KiB L1d loop overhead dominates.",
            "Naive i-j-k (column stride B)",
            "16x16 Tiled (L1-resident blocks)",
        ),
        "false_sharing" => (
            "False Sharing vs 64B Padding",
            "Disjoint 8B fields on one 64B line trigger MESI invalidations; 64B alignment eliminates coherence traffic.",
            "Unpadded {a, b} (offset 0, 8)",
            "_Alignas(64) {a, b} (offset 0, 64)",
        ),
        "branch_threshold" => (
            "Branch Predictor Collapse",
            "Unsorted threshold branches collapse predictor accuracy (~25-50% misses); sorting restores >99% prediction.",
            "Unsorted random array",
            "Sorted array (same multiset)",
        ),
        "pointer_chase" => (
            "Pointer Chasing & MLP=1",
            "Random cyclic hops serialize at MLP=1 on L2/DRAM latency; sequential hops trigger multi-line stream prefetch.",
            "Sattolo random cycle (MLP=1)",
            "Sequential cycle (prefetchable)",
        ),
        _ => ("Kernel", "", "Variant A", "Variant B"),
    }
}

fn read_pure_asm(root: &Path, spec: &KernelSpec) -> Result<String, String> {
    let asm_path = root
        .join("target")
        .join("xray-kernels")
        .join(format!("{}.pure.s", spec.id));
    if !asm_path.exists() {
        let _ = crate::kernel_runner::compile_asm(root, spec, false)?;
    }
    fs::read_to_string(&asm_path).map_err(|e| format!("read {}: {e}", asm_path.display()))
}

pub fn run_probe_query(
    profile: &HardwareProfile,
    ws_kb: usize,
    stride: usize,
    policy: ReplacementPolicy,
    prefetch: PrefetchMode,
    dependent: bool,
) -> Result<SimInspection, String> {
    run_synthetic_probe(profile, ws_kb, stride, policy, prefetch, dependent, 96)
        .map_err(|e| format!("probe sim error: {e:?}"))
}

struct FormattedVerdict {
    verdict: String,
    speedup_json: String,
    err_pct_json: String,
    t_stat_json: String,
    delta_pct_json: String,
}

fn format_verdict(verdict: &ComparisonVerdict, sim_speedup: Option<f64>) -> FormattedVerdict {
    match verdict {
        ComparisonVerdict::Significant {
            speedup_median,
            delta_pct,
            t_stat,
            ..
        } => {
            let err_pct_json = match sim_speedup {
                Some(sim_spd) => {
                    let err = ((sim_spd - *speedup_median) / speedup_median.max(1e-9)) * 100.0;
                    format!("{err:.2}")
                }
                None => "null".to_string(),
            };
            FormattedVerdict {
                verdict: "SIGNIFICANT".to_string(),
                speedup_json: format!("{speedup_median:.4}"),
                err_pct_json,
                t_stat_json: format!("{t_stat:.2}"),
                delta_pct_json: format!("{delta_pct:.2}"),
            }
        }
        ComparisonVerdict::Refused {
            reason,
            speedup_median,
            ..
        } => FormattedVerdict {
            verdict: reason.clone(),
            speedup_json: format!("{speedup_median:.4}"),
            err_pct_json: "null".to_string(),
            t_stat_json: "null".to_string(),
            delta_pct_json: "0.0".to_string(),
        },
    }
}

pub fn collect_silicon_sweeps(root: &Path, trials: usize) -> Result<Vec<SweepRow>, String> {
    let profile = if cfg!(target_arch = "aarch64") {
        HardwareProfile::M2_APPROX
    } else {
        HardwareProfile::X86_SERVER_APPROX
    };
    let sweep_trials = trials.clamp(5, 9);
    SWEEP_POINTS
        .iter()
        .map(|pt| run_sweep_point(root, pt, &profile, 2, sweep_trials))
        .collect()
}

pub fn export_bundle_pair(
    root: &Path,
    full_out_path: &Path,
    compact_out_path: &Path,
    trials: usize,
) -> Result<(), String> {
    let sweeps = collect_silicon_sweeps(root, trials)?;
    export_bundle_json_internal(root, full_out_path, trials, 96, 24, 64, &sweeps)?;
    export_bundle_json_internal(root, compact_out_path, trials, 24, 6, 20, &sweeps)
}

#[allow(dead_code)]
pub fn export_bundle_json(root: &Path, out_path: &Path, trials: usize) -> Result<(), String> {
    let sweeps = collect_silicon_sweeps(root, trials)?;
    export_bundle_json_internal(root, out_path, trials, 96, 24, 64, &sweeps)
}

#[allow(dead_code)]
pub fn export_bundle_json_with_limits(
    root: &Path,
    out_path: &Path,
    trials: usize,
    max_frames: usize,
    max_sets: usize,
    max_asm_lines: usize,
) -> Result<(), String> {
    let sweeps = collect_silicon_sweeps(root, trials)?;
    export_bundle_json_internal(
        root,
        out_path,
        trials,
        max_frames,
        max_sets,
        max_asm_lines,
        &sweeps,
    )
}

fn export_bundle_json_internal(
    root: &Path,
    out_path: &Path,
    trials: usize,
    max_frames: usize,
    max_sets: usize,
    max_asm_lines: usize,
    sweeps: &[SweepRow],
) -> Result<(), String> {
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }

    let profiles = [HardwareProfile::M2_APPROX, HardwareProfile::X86_SERVER_APPROX];
    let mut json = String::new();
    json.push_str("{\n");
    let _ = writeln!(
        json,
        "  \"host\": {{\"os\": {}, \"arch\": {}, \"trials\": {trials}}},",
        json_escape(std::env::consts::OS),
        json_escape(std::env::consts::ARCH)
    );

    json.push_str("  \"profiles\": [");
    for (i, p) in profiles.iter().enumerate() {
        if i > 0 {
            json.push(',');
        }
        let _ = write!(
            json,
            "{{\"name\":{},\"l1d_kb\":{},\"l1d_ways\":{},\"l2_kb\":{},\"l2_ways\":{},\"line_bytes\":{},\"l1_lat\":{},\"l2_lat\":{},\"dram_lat\":{},\"mshr_count\":{},\"branch_penalty\":{}}}",
            json_escape(p.name),
            p.l1d.size_bytes / 1024,
            p.l1d.ways,
            p.l2.size_bytes / 1024,
            p.l2.ways,
            p.l1d.line_bytes,
            p.l1d.hit_latency_cycles,
            p.l2.hit_latency_cycles,
            p.dram_latency_cycles,
            p.mshr_count,
            p.branch_mispredict_penalty_cycles,
        );
    }
    json.push_str("],\n");

    // Precompute capacity cliff sweep for static offline fallback (stride=64B, no prefetcher to expose true cache capacity cliffs).
    json.push_str("  \"capacity_sweep\": [");
    let sweep_sizes_kb = [16usize, 32, 64, 128, 256, 512, 1024, 2048, 4096];
    let mut first_sweep = true;
    for p in profiles {
        for &kb in &sweep_sizes_kb {
            let insp = run_probe_query(
                &p,
                kb,
                64,
                ReplacementPolicy::TreePlru,
                PrefetchMode::Disabled,
                false,
            )?;
            let l1 = insp.report.memory.per_core_l1[0];
            let l1_miss_pct = l1.miss_rate() * 100.0;
            let dram_miss_pct = if l1.accesses == 0 {
                0.0
            } else {
                (insp.report.memory.dram_reads as f64 / l1.accesses as f64) * 100.0
            };
            if !first_sweep {
                json.push(',');
            }
            first_sweep = false;
            let _ = write!(
                json,
                "{{\"profile\":{},\"ws_kb\":{kb},\"l1_miss_pct\":{l1_miss_pct:.2},\"l2_miss_pct\":{dram_miss_pct:.2},\"dram_reads\":{},\"cycles\":{}}}",
                json_escape(p.name),
                insp.report.memory.dram_reads,
                insp.report.total_cycles
            );
        }
    }
    json.push_str("],\n");

    json.push_str("  \"silicon_sweeps\": [\n");
    for (s_idx, row) in sweeps.iter().enumerate() {
        let pt = &row.point;
        let sim_spd = row
            .sim
            .as_ref()
            .map(|(sa, sb)| sa.total_cycles as f64 / sb.total_cycles.max(1) as f64);
        let fv = format_verdict(&row.silicon.verdict, sim_spd);
        let hops = (pt.size * pt.bench_iters).max(1) as f64;
        let (ns_a_json, ns_b_json) = if pt.kernel_id == "pointer_chase" {
            (
                format!("{:.3}", row.silicon.summary_a.median / hops),
                format!("{:.3}", row.silicon.summary_b.median / hops),
            )
        } else {
            ("null".to_string(), "null".to_string())
        };
        let sim_spd_json = match sim_spd {
            Some(v) => format!("{v:.4}"),
            None => "null".to_string(),
        };
        if s_idx > 0 {
            json.push_str(",\n");
        }
        let _ = write!(
            json,
            concat!(
                "    {{",
                "\"kernel_id\":{},\"label\":{},\"ws_kb\":{},\"size\":{},\"bench_iters\":{},",
                "\"med_a_ms\":{:.3},\"cv_a_pct\":{:.2},\"med_b_ms\":{:.3},\"cv_b_pct\":{:.2},",
                "\"verdict\":{},\"speedup\":{},\"t_stat\":{},\"sim_speedup\":{},",
                "\"ns_per_hop_a\":{},\"ns_per_hop_b\":{}",
                "}}"
            ),
            json_escape(pt.kernel_id),
            json_escape(pt.label),
            pt.working_set_bytes / 1024,
            pt.size,
            pt.bench_iters,
            row.silicon.summary_a.median / 1e6,
            row.silicon.summary_a.cv * 100.0,
            row.silicon.summary_b.median / 1e6,
            row.silicon.summary_b.cv * 100.0,
            json_escape(&fv.verdict),
            fv.speedup_json,
            fv.t_stat_json,
            sim_spd_json,
            ns_a_json,
            ns_b_json,
        );
    }
    json.push_str("\n  ],\n");

    json.push_str("  \"kernels\": [\n");
    for (k_idx, spec) in KERNELS.iter().enumerate() {
        let (pure_a, pure_b) = crate::kernel_runner::compile_asm(root, spec, false)?;
        let (trace_a, trace_b) = crate::kernel_runner::compile_asm(root, spec, true)?;
        let drift = evaluate_codegen_drift(&pure_a, &pure_b, spec.drift);
        let asm_text = read_pure_asm(root, spec)?;
        let asm_a = extract_asm_function_text(&asm_text, "kernel_variant_a", max_asm_lines).join("\n");
        let asm_b = extract_asm_function_text(&asm_text, "kernel_variant_b", max_asm_lines).join("\n");

        let trace_bin = compile_binary(root, spec, true)?;
        let build_dir = root.join("target").join("xray-kernels");
        let trace_a_path = build_dir.join(format!("{}.a.bin", spec.id));
        let trace_b_path = build_dir.join(format!("{}.b.bin", spec.id));
        let run_a = run_kernel_binary(
            &trace_bin,
            'a',
            spec.default_size,
            spec.default_iters,
            Some(&trace_a_path),
        )?;
        let run_b = run_kernel_binary(
            &trace_bin,
            'b',
            spec.default_size,
            spec.default_iters,
            Some(&trace_b_path),
        )?;
        let ev_a = decode_trace(&fs::read(&trace_a_path).map_err(|e| format!("{e}"))?)
            .map_err(|e| format!("{e:?}"))?;
        let ev_b = decode_trace(&fs::read(&trace_b_path).map_err(|e| format!("{e:?}"))?)
            .map_err(|e| format!("{e:?}"))?;

        let cfg = SimConfig::multi_core(spec.num_cores);
        let mut m2_a =
            simulate_system_with_inspection(&HardwareProfile::M2_APPROX, &cfg, &ev_a, max_frames)
                .map_err(|e| format!("{e:?}"))?;
        let mut m2_b =
            simulate_system_with_inspection(&HardwareProfile::M2_APPROX, &cfg, &ev_b, max_frames)
                .map_err(|e| format!("{e:?}"))?;
        let mut x86_a = simulate_system_with_inspection(
            &HardwareProfile::X86_SERVER_APPROX,
            &cfg,
            &ev_a,
            0,
        )
        .map_err(|e| format!("{e:?}"))?;
        let mut x86_b = simulate_system_with_inspection(
            &HardwareProfile::X86_SERVER_APPROX,
            &cfg,
            &ev_b,
            0,
        )
        .map_err(|e| format!("{e:?}"))?;
        m2_a.l1_sets.truncate(max_sets);
        m2_b.l1_sets.truncate(max_sets);
        x86_a.l1_sets.truncate(max_sets);
        x86_b.l1_sets.truncate(max_sets);

        let silicon = benchmark_kernel_pair(root, spec, 2, trials)?;
        let m2_sim_spd = m2_a.report.total_cycles as f64 / m2_b.report.total_cycles.max(1) as f64;
        let x86_sim_spd =
            x86_a.report.total_cycles as f64 / x86_b.report.total_cycles.max(1) as f64;

        let fv = format_verdict(&silicon.verdict, Some(m2_sim_spd));

        let (title, claim, label_a, label_b) = kernel_metadata(spec.id);
        let simd_suppressed = (pure_a.simd_ops > 0) != (trace_a.simd_ops > 0)
            || (pure_b.simd_ops > 0) != (trace_b.simd_ops > 0);
        let drift_label = match &drift {
            DriftStatus::Clean => "Clean".to_string(),
            DriftStatus::Warning(w) => format!("Warning: {}", w.join("; ")),
            DriftStatus::Refused(r) => format!("Refused: {r}"),
        };

        if k_idx > 0 {
            json.push_str(",\n");
        }
        let _ = write!(
            json,
            concat!(
                "    {{\n",
                "      \"id\": {},\n",
                "      \"title\": {},\n",
                "      \"claim\": {},\n",
                "      \"label_a\": {},\n",
                "      \"label_b\": {},\n",
                "      \"trace_size\": {},\n",
                "      \"bench_size\": {},\n",
                "      \"bench_iters\": {},\n",
                "      \"num_cores\": {},\n",
                "      \"checksum_a\": {},\n",
                "      \"checksum_b\": {},\n",
                "      \"checksum_match\": {},\n",
                "      \"audit\": {{\"pure_a\": {}, \"pure_b\": {}, \"trace_a\": {}, \"trace_b\": {}, \"simd_suppressed_by_trace\": {}, \"status\": {}}},\n",
                "      \"asm_a\": {},\n",
                "      \"asm_b\": {},\n",
                "      \"sim_m2\": {{\"speedup\": {:.4}, \"a\": {}, \"b\": {}}},\n",
                "      \"sim_x86\": {{\"speedup\": {:.4}, \"a\": {}, \"b\": {}}},\n",
                "      \"silicon\": {{\"med_a_ms\": {:.4}, \"cv_a_pct\": {:.2}, \"med_b_ms\": {:.4}, \"cv_b_pct\": {:.2}, \"verdict\": {}, \"speedup\": {}, \"sim_error_pct\": {}, \"t_stat\": {}, \"delta_pct\": {}}}\n",
                "    }}"
            ),
            json_escape(spec.id),
            json_escape(title),
            json_escape(claim),
            json_escape(label_a),
            json_escape(label_b),
            spec.default_size,
            spec.bench_size,
            spec.bench_iters,
            spec.num_cores,
            json_escape(&run_a.checksum),
            json_escape(&run_b.checksum),
            run_a.checksum == run_b.checksum,
            asm_profile_to_json(&pure_a),
            asm_profile_to_json(&pure_b),
            asm_profile_to_json(&trace_a),
            asm_profile_to_json(&trace_b),
            simd_suppressed,
            json_escape(&drift_label),
            json_escape(&asm_a),
            json_escape(&asm_b),
            m2_sim_spd,
            sim_inspection_to_json(&m2_a),
            sim_inspection_to_json(&m2_b),
            x86_sim_spd,
            sim_inspection_to_json(&x86_a),
            sim_inspection_to_json(&x86_b),
            silicon.summary_a.median / 1e6,
            silicon.summary_a.cv * 100.0,
            silicon.summary_b.median / 1e6,
            silicon.summary_b.cv * 100.0,
            json_escape(&fv.verdict),
            fv.speedup_json,
            fv.err_pct_json,
            fv.t_stat_json,
            fv.delta_pct_json,
        );
    }

    json.push_str("\n  ]\n}\n");
    fs::write(out_path, json).map_err(|e| format!("write {}: {e}", out_path.display()))
}
