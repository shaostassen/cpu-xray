use std::cell::RefCell;
use std::fmt::Write as _;

use xray_core::HardwareProfile;
use xray_core::cache::{MesiState, ReplacementPolicy};
use xray_core::pipeline::{SimConfig, SimInspection, simulate_system_with_inspection};
use xray_core::prefetch::PrefetchMode;
use xray_core::probe::run_synthetic_probe;
use xray_core::trace_io::decode_trace;

thread_local! {
    static RESULT_BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn mesi_code(m: MesiState) -> &'static str {
    match m {
        MesiState::Invalid => "I",
        MesiState::Shared => "S",
        MesiState::Exclusive => "E",
        MesiState::Modified => "M",
    }
}

fn format_inspection_json(insp: &SimInspection, max_sets: usize, max_frames: usize) -> String {
    let r = &insp.report;
    let b = &r.breakdown;
    let l1 = r.memory.per_core_l1.first().copied().unwrap_or_default();
    let l2 = r.memory.shared_l2;
    let pf = r.memory.prefetcher;

    let mut s = String::new();
    let _ = write!(
        s,
        concat!(
            "{{",
            "\"total_cycles\":{},\"ops_executed\":{},\"ipc\":{:.4},",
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

    for (s_i, (set_idx, slots)) in insp.l1_sets.iter().take(max_sets).enumerate() {
        if s_i > 0 {
            s.push(',');
        }
        let _ = write!(s, "{{\"set\":{set_idx},\"ways\":[");
        for (w_i, slot) in slots.iter().enumerate() {
            if w_i > 0 {
                s.push(',');
            }
            let _ = write!(
                s,
                "{{\"way\":{},\"valid\":{},\"dirty\":{},\"prefetched\":{},\"mesi\":\"{}\",\"tag\":\"0x{:x}\"}}",
                slot.way,
                slot.valid,
                slot.dirty,
                slot.prefetched,
                mesi_code(slot.mesi),
                slot.tag
            );
        }
        s.push_str("]}");
    }

    s.push_str("],\"frames\":[");
    for (f_i, fr) in insp.frames.iter().take(max_frames).enumerate() {
        if f_i > 0 {
            s.push(',');
        }
        let set_json = match fr.set_idx {
            Some(idx) => idx.to_string(),
            None => "null".to_string(),
        };
        let _ = write!(
            s,
            "{{\"idx\":{},\"core\":{},\"pc\":\"0x{:x}\",\"op\":\"{}\",\"addr\":\"0x{:x}\",\"outcome\":\"{}\",\"set\":{},\"cycles\":{},\"breakdown\":{{\"compute\":{},\"l1\":{},\"l2\":{},\"dram\":{},\"coherence\":{},\"branch\":{}}}}}",
            fr.index,
            fr.core_id,
            fr.pc,
            fr.op,
            fr.addr_or_target,
            fr.outcome,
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
    s.push_str("]}");
    s
}

fn store_result(json: String) -> *const u8 {
    RESULT_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        buf.clear();
        buf.extend_from_slice(json.as_bytes());
        buf.as_ptr()
    })
}

fn resolve_profile(profile_id: u32) -> HardwareProfile {
    match profile_id {
        1 => HardwareProfile::X86_SERVER_APPROX,
        _ => HardwareProfile::M2_APPROX,
    }
}

/// Allocates `len` bytes in WASM linear memory for host trace uploads.
#[unsafe(no_mangle)]
pub extern "C" fn xray_alloc(len: usize) -> *mut u8 {
    let mut buf = vec![0u8; len];
    let ptr = buf.as_mut_ptr();
    core::mem::forget(buf);
    ptr
}

/// Frees a buffer previously allocated by `xray_alloc`.
///
/// # Safety
/// `ptr` must have been returned by `xray_alloc(len)` and not already freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xray_free(ptr: *mut u8, len: usize) {
    if !ptr.is_null() && len > 0 {
        // SAFETY: `ptr` and `len` originate from `xray_alloc` with exact length == capacity.
        unsafe {
            let _ = Vec::from_raw_parts(ptr, len, len);
        }
    }
}

/// Runs a deterministic probe in `xray-core` and writes compact JSON into a reusable buffer.
#[unsafe(no_mangle)]
pub extern "C" fn xray_probe(
    profile_id: u32,
    ws_kb: u32,
    stride: u32,
    policy_id: u32,
    prefetch_id: u32,
    dependent: u32,
) -> *const u8 {
    let profile = resolve_profile(profile_id);
    let policy = match policy_id {
        1 => ReplacementPolicy::Lru,
        _ => ReplacementPolicy::TreePlru,
    };
    let prefetch = match prefetch_id {
        0 => PrefetchMode::Disabled,
        1 => PrefetchMode::NextLine,
        2 => PrefetchMode::Stride,
        _ => PrefetchMode::NextLineAndStride,
    };

    let json = match run_synthetic_probe(
        &profile,
        ws_kb as usize,
        stride as usize,
        policy,
        prefetch,
        dependent != 0,
        0,
    ) {
        Ok(insp) => format_inspection_json(&insp, 0, 0),
        Err(err) => format!("{{\"error\":\"{err:?}\"}}"),
    };

    store_result(json)
}

/// Decodes an uploaded `XRAYTR01` binary trace buffer and simulates it through `xray-core`.
///
/// # Safety
/// `ptr` must point to `len` readable bytes inside WASM linear memory (allocated via `xray_alloc`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xray_simulate_trace(
    ptr: *const u8,
    len: usize,
    profile_id: u32,
    num_cores: u32,
) -> *const u8 {
    if ptr.is_null() || len == 0 {
        return store_result("{\"error\":\"EmptyTrace\"}".to_string());
    }
    // SAFETY: Caller passes a valid WASM buffer allocated via `xray_alloc`.
    let bytes = unsafe { core::slice::from_raw_parts(ptr, len) };
    let json = match decode_trace(bytes) {
        Ok(events) => {
            let profile = resolve_profile(profile_id);
            let max_core = events.iter().map(|e| usize::from(e.core_id)).max().unwrap_or(0) + 1;
            let cores = (num_cores as usize).max(max_core).clamp(1, 16);
            let cfg = SimConfig::multi_core(cores);
            match simulate_system_with_inspection(&profile, &cfg, &events, 24) {
                Ok(insp) => format_inspection_json(&insp, 8, 24),
                Err(err) => format!("{{\"error\":\"{err:?}\"}}"),
            }
        }
        Err(err) => format!("{{\"error\":\"{err:?}\"}}"),
    };
    store_result(json)
}

#[unsafe(no_mangle)]
pub extern "C" fn xray_result_len() -> usize {
    RESULT_BUF.with(|cell| cell.borrow().len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use xray_core::{EventKind, TraceEvent};
    use xray_core::trace_io::encode_trace;

    unsafe fn read_result_string(ptr: *const u8) -> String {
        let len = xray_result_len();
        let bytes = unsafe { core::slice::from_raw_parts(ptr, len) };
        String::from_utf8(bytes.to_vec()).expect("valid utf8 json")
    }

    #[test]
    fn wasm_probe_returns_expected_json_metrics() {
        let ptr = xray_probe(0, 64, 64, 0, 3, 0);
        let out = unsafe { read_result_string(ptr) };
        assert!(out.contains("\"total_cycles\":"));
        assert!(out.contains("\"l1_sets\":"));
        assert!(!out.contains("\"error\""));
    }

    #[test]
    fn wasm_simulate_trace_executes_encoded_trace_and_frees_buffer() {
        let events = [
            TraceEvent {
                core_id: 0,
                pc: 0x1000,
                kind: EventKind::Load {
                    addr: 0x40000,
                    size: 8,
                },
            },
            TraceEvent {
                core_id: 0,
                pc: 0x1004,
                kind: EventKind::Compute { cycles: 3 },
            },
        ];
        let encoded = encode_trace(&events);
        let buf = xray_alloc(encoded.len());
        assert!(!buf.is_null());
        unsafe {
            core::ptr::copy_nonoverlapping(encoded.as_ptr(), buf, encoded.len());
            let res_ptr = xray_simulate_trace(buf, encoded.len(), 0, 1);
            let out = read_result_string(res_ptr);
            xray_free(buf, encoded.len());
            assert!(out.contains("\"ops_executed\":2"));
            assert!(out.contains("\"frames\":["));
        }
    }

    #[test]
    fn wasm_simulate_trace_rejects_empty_and_corrupt_buffers() {
        let empty_ptr = unsafe { xray_simulate_trace(core::ptr::null(), 0, 0, 1) };
        let empty_out = unsafe { read_result_string(empty_ptr) };
        assert_eq!(empty_out, "{\"error\":\"EmptyTrace\"}");

        let bad = b"NOT_XRAY_TRACE_16B";
        let bad_ptr = unsafe { xray_simulate_trace(bad.as_ptr(), bad.len(), 0, 1) };
        let bad_out = unsafe { read_result_string(bad_ptr) };
        assert!(bad_out.contains("\"error\":\"BadMagic\""));
    }
}
