use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::branch::{BranchPredictor, BranchPredictorKind, BranchStats};
use crate::cache::{CacheSlotView, ReplacementPolicy};
use crate::coherence::{CoherenceStats, CoherentMemorySystem, MemoryAccessResult, PrefetchFill};
use crate::prefetch::{MAX_PREFETCH_TARGETS, PrefetchMode};
use crate::{EventKind, HardwareProfile, RefusalReason, TraceEvent};

/// Full simulation configuration across cache, prefetch, coherence, and branch prediction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimConfig {
    pub num_cores: usize,
    pub replacement: ReplacementPolicy,
    pub prefetch: PrefetchMode,
    pub branch_predictor: BranchPredictorKind,
}

impl SimConfig {
    #[must_use]
    pub const fn single_core_default() -> Self {
        Self {
            num_cores: 1,
            replacement: ReplacementPolicy::TreePlru,
            prefetch: PrefetchMode::NextLineAndStride,
            branch_predictor: BranchPredictorKind::GShare {
                entries: 1024,
                history_bits: 10,
            },
        }
    }

    #[must_use]
    pub const fn multi_core(num_cores: usize) -> Self {
        Self {
            num_cores,
            ..Self::single_core_default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StallCause {
    L1Hit,
    L2Stall,
    DramStall,
    CoherenceStall,
}

/// Mutually exclusive cycle buckets summing strictly to `total_cycles` for a core.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StallBreakdown {
    pub compute_cycles: u64,
    pub l1_hit_cycles: u64,
    pub l2_stall_cycles: u64,
    pub dram_stall_cycles: u64,
    pub coherence_stall_cycles: u64,
    pub branch_flush_cycles: u64,
}

impl StallBreakdown {
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.compute_cycles
            + self.l1_hit_cycles
            + self.l2_stall_cycles
            + self.dram_stall_cycles
            + self.coherence_stall_cycles
            + self.branch_flush_cycles
    }

    fn add_cause(&mut self, cause: StallCause, cycles: u64) {
        match cause {
            StallCause::L1Hit => self.l1_hit_cycles += cycles,
            StallCause::L2Stall => self.l2_stall_cycles += cycles,
            StallCause::DramStall => self.dram_stall_cycles += cycles,
            StallCause::CoherenceStall => self.coherence_stall_cycles += cycles,
        }
    }
}

/// Single trace step frame captured for interactive scrubber visualization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TraceFrame {
    pub index: usize,
    pub core_id: u8,
    pub pc: u64,
    pub op: &'static str,
    pub addr_or_target: u64,
    pub outcome: &'static str,
    pub set_idx: Option<usize>,
    pub total_cycles: u64,
    pub breakdown: StallBreakdown,
}

/// Complete report emitted by `simulate_system`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimReport {
    pub total_cycles: u64,
    pub ops_executed: u64,
    pub bottleneck_core: u8,
    pub breakdown: StallBreakdown,
    pub per_core_cycles: Vec<u64>,
    pub per_core_breakdowns: Vec<StallBreakdown>,
    pub memory: CoherenceStats,
    pub branches: BranchStats,
}

impl SimReport {
    #[must_use]
    pub fn ipc(&self) -> f64 {
        if self.total_cycles == 0 {
            0.0
        } else {
            self.ops_executed as f64 / self.total_cycles as f64
        }
    }
}

#[derive(Debug, Clone)]
struct CorePipelineState {
    clock: u64,
    ops_in_cycle: u8,
    ops_executed: u64,
    last_load_ready: u64,
    last_load_cause: StallCause,
    mshrs: Vec<(u64, StallCause)>,
    pending_prefetches: BTreeMap<u64, (u64, StallCause)>,
    breakdown: StallBreakdown,
    predictor: BranchPredictor,
}

impl CorePipelineState {
    fn new(kind: BranchPredictorKind, mshr_cap: usize) -> Result<Self, RefusalReason> {
        Ok(Self {
            clock: 0,
            ops_in_cycle: 0,
            ops_executed: 0,
            last_load_ready: 0,
            last_load_cause: StallCause::L1Hit,
            mshrs: Vec::with_capacity(mshr_cap),
            pending_prefetches: BTreeMap::new(),
            breakdown: StallBreakdown::default(),
            predictor: BranchPredictor::new(kind)?,
        })
    }

    fn advance_clock_to(&mut self, target: u64, cause: StallCause) {
        if target > self.clock {
            let stall = target - self.clock;
            self.clock = target;
            self.breakdown.add_cause(cause, stall);
            self.ops_in_cycle = 0;
        }
    }

    fn advance_issue_slot(&mut self, issue_width: u8) {
        self.ops_executed += 1;
        self.ops_in_cycle += 1;
        if self.ops_in_cycle >= issue_width {
            self.clock += 1;
            self.breakdown.compute_cycles += 1;
            self.ops_in_cycle = 0;
        }
    }

    fn retire_completed_mshrs(&mut self) {
        let now = self.clock;
        self.mshrs.retain(|&(ready, _)| ready > now);
    }

    fn allocate_mshr(&mut self, ready: u64, cause: StallCause, mshr_cap: usize) {
        self.retire_completed_mshrs();
        while self.mshrs.len() >= mshr_cap {
            let (earliest_idx, earliest_ready, earliest_cause) = self
                .mshrs
                .iter()
                .enumerate()
                .min_by_key(|&(_, &(r, _))| r)
                .map(|(i, &(r, c))| (i, r, c))
                .expect("mshrs non-empty");
            self.advance_clock_to(earliest_ready, earliest_cause);
            self.mshrs.swap_remove(earliest_idx);
            self.retire_completed_mshrs();
        }
        self.mshrs.push((ready, cause));
    }

    fn record_prefetches(
        &mut self,
        fills: [Option<PrefetchFill>; MAX_PREFETCH_TARGETS],
        mshr_cap: usize,
    ) {
        for fill in fills.into_iter().flatten() {
            let cause = if fill.from_dram {
                StallCause::DramStall
            } else {
                StallCause::L2Stall
            };
            let ready = self.clock + u64::from(fill.latency_cycles);
            self.allocate_mshr(ready, cause, mshr_cap);
            self.pending_prefetches.insert(fill.line_addr, (ready, cause));
        }
    }

    fn finish(&mut self) {
        let mut max_ready = self.last_load_ready;
        let mut max_cause = self.last_load_cause;
        for &(ready, cause) in &self.mshrs {
            if ready > max_ready {
                max_ready = ready;
                max_cause = cause;
            }
        }
        if max_ready > self.clock {
            self.advance_clock_to(max_ready, max_cause);
        } else if self.ops_in_cycle > 0 {
            self.clock += 1;
            self.breakdown.compute_cycles += 1;
            self.ops_in_cycle = 0;
        }
    }
}

fn classify_cause(res: &MemoryAccessResult) -> StallCause {
    if res.coherence_stall {
        StallCause::CoherenceStall
    } else if res.dram_cycles > 0 {
        StallCause::DramStall
    } else if res.l2_cycles > 0 {
        StallCause::L2Stall
    } else {
        StallCause::L1Hit
    }
}

struct MemEventCtx<'a> {
    profile: &'a HardwareProfile,
    memory: &'a mut CoherentMemorySystem,
    core: &'a mut CorePipelineState,
    line_coherence_ready: &'a mut BTreeMap<u64, u64>,
}

fn handle_memory_event(
    ctx: MemEventCtx<'_>,
    ev: TraceEvent,
    addr: u64,
    size: u8,
    is_write: bool,
    is_dependent_load: bool,
) -> Result<MemoryAccessResult, RefusalReason> {
    if is_dependent_load {
        ctx.core
            .advance_clock_to(ctx.core.last_load_ready, ctx.core.last_load_cause);
    }

    let (res, fills) = ctx
        .memory
        .access_detailed(ev.core_id, ev.pc, addr, size, is_write)?;
    ctx.core.advance_issue_slot(ctx.profile.issue_width);

    let line_bytes = ctx.profile.l1d.line_bytes as u64;
    let line_addr = (addr / line_bytes) * line_bytes;

    // If this demand access hit a prefetched line whose fill is still in-flight, preserve fill completion time.
    let inflight_pf = ctx.core.pending_prefetches.remove(&line_addr);

    if res.coherence_stall {
        if let Some(&prev_ready) = ctx.line_coherence_ready.get(&line_addr) {
            ctx.core
                .advance_clock_to(prev_ready, StallCause::CoherenceStall);
        }
        let complete_at = ctx.core.clock + u64::from(res.total_cycles());
        ctx.line_coherence_ready.insert(line_addr, complete_at);
        ctx.core
            .allocate_mshr(complete_at, StallCause::CoherenceStall, ctx.profile.mshr_count);
        if !is_write {
            ctx.core.last_load_ready = complete_at;
            ctx.core.last_load_cause = StallCause::CoherenceStall;
        }
    } else {
        let lat = u64::from(res.total_cycles());
        let mut ready = ctx.core.clock + lat;
        let mut cause = classify_cause(&res);

        if let Some((pf_ready, pf_cause)) = inflight_pf
            && pf_ready > ready
        {
            ready = pf_ready;
            cause = pf_cause;
        }

        if res.total_cycles() > ctx.profile.l1d.hit_latency_cycles {
            ctx.core
                .allocate_mshr(ready, cause, ctx.profile.mshr_count);
            ctx.line_coherence_ready
                .entry(line_addr)
                .and_modify(|r| {
                    if ready > *r {
                        *r = ready;
                    }
                })
                .or_insert(ready);
        }

        if !is_write {
            ctx.core.last_load_ready = ready;
            ctx.core.last_load_cause = cause;
        }
    }

    ctx.core.record_prefetches(fills, ctx.profile.mshr_count);
    Ok(res)
}

/// Extended inspection output for interactive UI rendering (trace frames + L1d set/way occupancy).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimInspection {
    pub report: SimReport,
    pub frames: Vec<TraceFrame>,
    pub l1_sets: Vec<(usize, Vec<CacheSlotView>)>,
}

/// Runs a trace through the coupled cache, prefetcher, MESI coherence, branch predictor, and ROB/MLP model.
pub fn simulate_system(
    profile: &HardwareProfile,
    config: &SimConfig,
    events: &[TraceEvent],
) -> Result<SimReport, RefusalReason> {
    Ok(simulate_system_with_inspection(profile, config, events, 0)?.report)
}

/// Runs a trace while optionally capturing up to `max_frames` step-by-step scrubber frames and L1d set views.
pub fn simulate_system_with_inspection(
    profile: &HardwareProfile,
    config: &SimConfig,
    events: &[TraceEvent],
    max_frames: usize,
) -> Result<SimInspection, RefusalReason> {
    if !profile.is_valid() {
        return Err(RefusalReason::InvalidProfile);
    }
    if events.is_empty() {
        return Err(RefusalReason::EmptyTrace);
    }

    let mut memory = CoherentMemorySystem::new(
        *profile,
        config.num_cores,
        config.replacement,
        config.prefetch,
    )?;

    let mut cores = Vec::with_capacity(config.num_cores);
    for _ in 0..config.num_cores {
        cores.push(CorePipelineState::new(
            config.branch_predictor,
            profile.mshr_count,
        )?);
    }

    let mut line_coherence_ready: BTreeMap<u64, u64> = BTreeMap::new();
    let mut frames = Vec::with_capacity(max_frames.min(events.len()));

    for (ev_idx, &ev) in events.iter().enumerate() {
        let core_idx = usize::from(ev.core_id);
        if core_idx >= cores.len() {
            return Err(RefusalReason::InvalidProfile);
        }

        let (op, addr_or_target, outcome, set_idx) = match ev.kind {
            EventKind::Load { addr, size } => {
                let res = handle_memory_event(
                    MemEventCtx {
                        profile,
                        memory: &mut memory,
                        core: &mut cores[core_idx],
                        line_coherence_ready: &mut line_coherence_ready,
                    },
                    ev,
                    addr,
                    size,
                    false,
                    false,
                )?;
                let set = memory.l1_cache(core_idx).map(|c| c.decode_addr(addr).1);
                ("LOAD", addr, outcome_label(&res), set)
            }
            EventKind::DependentLoad { addr, size } => {
                let res = handle_memory_event(
                    MemEventCtx {
                        profile,
                        memory: &mut memory,
                        core: &mut cores[core_idx],
                        line_coherence_ready: &mut line_coherence_ready,
                    },
                    ev,
                    addr,
                    size,
                    false,
                    true,
                )?;
                let set = memory.l1_cache(core_idx).map(|c| c.decode_addr(addr).1);
                ("DEP_LOAD", addr, outcome_label(&res), set)
            }
            EventKind::Store { addr, size } => {
                let res = handle_memory_event(
                    MemEventCtx {
                        profile,
                        memory: &mut memory,
                        core: &mut cores[core_idx],
                        line_coherence_ready: &mut line_coherence_ready,
                    },
                    ev,
                    addr,
                    size,
                    true,
                    false,
                )?;
                let set = memory.l1_cache(core_idx).map(|c| c.decode_addr(addr).1);
                ("STORE", addr, outcome_label(&res), set)
            }
            EventKind::Branch { pc, target, taken } => {
                let core = &mut cores[core_idx];
                core.advance_issue_slot(profile.issue_width);
                let mispred = core.predictor.observe(pc, taken);
                if mispred {
                    let pen = u64::from(profile.branch_mispredict_penalty_cycles);
                    core.clock += pen;
                    core.breakdown.branch_flush_cycles += pen;
                    core.ops_in_cycle = 0;
                }
                (
                    "BRANCH",
                    target,
                    if mispred { "BR_MISS" } else { "BR_HIT" },
                    None,
                )
            }
            EventKind::Compute { cycles } => {
                let core = &mut cores[core_idx];
                core.ops_executed += 1;
                core.clock += u64::from(cycles);
                core.breakdown.compute_cycles += u64::from(cycles);
                core.ops_in_cycle = 0;
                ("COMPUTE", u64::from(cycles), "COMPUTE", None)
            }
        };

        if frames.len() < max_frames {
            let c = &cores[core_idx];
            frames.push(TraceFrame {
                index: ev_idx,
                core_id: ev.core_id,
                pc: ev.pc,
                op,
                addr_or_target,
                outcome,
                set_idx,
                total_cycles: c.clock,
                breakdown: c.breakdown,
            });
        }
    }

    let mut total_cycles = 0u64;
    let mut bottleneck_core = 0u8;
    let mut ops_executed = 0u64;
    let mut per_core_cycles = Vec::with_capacity(cores.len());
    let mut per_core_breakdowns = Vec::with_capacity(cores.len());
    let mut branches = BranchStats::default();

    for (idx, core) in cores.iter_mut().enumerate() {
        core.finish();
        debug_assert_eq!(core.clock, core.breakdown.total());
        ops_executed += core.ops_executed;
        per_core_cycles.push(core.clock);
        per_core_breakdowns.push(core.breakdown);
        let b = core.predictor.stats();
        branches.branches += b.branches;
        branches.hits += b.hits;
        branches.mispredicts += b.mispredicts;

        if core.clock >= total_cycles {
            total_cycles = core.clock;
            bottleneck_core = idx as u8;
        }
    }

    let mut l1_sets = Vec::new();
    if let Some(l1) = memory.l1_cache(usize::from(bottleneck_core)) {
        let mut count = 0usize;
        for set_idx in 0..l1.num_sets() {
            let slots = l1.inspect_set(set_idx);
            if slots.iter().any(|s| s.valid) {
                l1_sets.push((set_idx, slots));
                count += 1;
                if count >= 24 {
                    break;
                }
            }
        }
    }

    let breakdown = per_core_breakdowns[usize::from(bottleneck_core)];
    Ok(SimInspection {
        report: SimReport {
            total_cycles,
            ops_executed,
            bottleneck_core,
            breakdown,
            per_core_cycles,
            per_core_breakdowns,
            memory: memory.stats(),
            branches,
        },
        frames,
        l1_sets,
    })
}

fn outcome_label(res: &MemoryAccessResult) -> &'static str {
    if res.coherence_stall {
        "COHERENCE"
    } else if res.dram_cycles > 0 {
        "DRAM_MISS"
    } else if res.l2_cycles > 0 {
        "L2_HIT"
    } else {
        "L1_HIT"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stall_breakdown_sums_strictly_to_total_cycles() {
        let profile = HardwareProfile::M2_APPROX;
        let cfg = SimConfig::single_core_default();
        let events: Vec<TraceEvent> = (0..32u64)
            .flat_map(|i| {
                [
                    TraceEvent {
                        core_id: 0,
                        pc: 0x1000,
                        kind: EventKind::Load {
                            addr: 0x10_0000 + i * 64,
                            size: 8,
                        },
                    },
                    TraceEvent {
                        core_id: 0,
                        pc: 0x1004,
                        kind: EventKind::Compute { cycles: 2 },
                    },
                    TraceEvent {
                        core_id: 0,
                        pc: 0x1008,
                        kind: EventKind::Branch {
                            pc: 0x1008,
                            target: 0x1000,
                            taken: i < 31,
                        },
                    },
                ]
            })
            .collect();

        let report = simulate_system(&profile, &cfg, &events).unwrap();
        assert_eq!(report.breakdown.total(), report.total_cycles);
        assert!(report.total_cycles > 0);
    }

    #[test]
    fn independent_loads_overlap_via_mshrs_while_dependent_loads_serialize() {
        let profile = HardwareProfile::X86_SERVER_APPROX;
        let mut cfg = SimConfig::single_core_default();
        cfg.prefetch = PrefetchMode::Disabled;

        // 16 distinct DRAM lines (stride 4096 B across pages so prefetcher doesn't interfere anyway).
        let independent: Vec<TraceEvent> = (0..16u64)
            .map(|i| TraceEvent {
                core_id: 0,
                pc: 0x1000,
                kind: EventKind::Load {
                    addr: 0x10_0000 + i * 4096,
                    size: 8,
                },
            })
            .collect();

        let dependent: Vec<TraceEvent> = (0..16u64)
            .map(|i| TraceEvent {
                core_id: 0,
                pc: 0x1000,
                kind: EventKind::DependentLoad {
                    addr: 0x10_0000 + i * 4096,
                    size: 8,
                },
            })
            .collect();

        let rep_indep = simulate_system(&profile, &cfg, &independent).unwrap();
        let rep_dep = simulate_system(&profile, &cfg, &dependent).unwrap();

        assert_eq!(rep_indep.breakdown.total(), rep_indep.total_cycles);
        assert_eq!(rep_dep.breakdown.total(), rep_dep.total_cycles);
        // With mshr_count = 12, 16 independent misses finish in ~2 DRAM waves (~400 cycles),
        // whereas 16 dependent misses serialize (~16 * 198 = ~3168 cycles).
        assert!(
            rep_dep.total_cycles > rep_indep.total_cycles * 5,
            "expected >5x MLP gap, indep={}, dep={}",
            rep_indep.total_cycles,
            rep_dep.total_cycles
        );
        assert!(rep_dep.breakdown.dram_stall_cycles > rep_indep.breakdown.dram_stall_cycles * 5);
    }

    #[test]
    fn false_sharing_produces_coherence_stalls_removed_by_padding() {
        let profile = HardwareProfile::X86_SERVER_APPROX;
        let cfg = SimConfig::multi_core(2);

        let mut unpadded = Vec::new();
        let mut padded = Vec::new();
        for _ in 0..40 {
            unpadded.push(TraceEvent {
                core_id: 0,
                pc: 0x2000,
                kind: EventKind::Store { addr: 0x40_0000, size: 8 },
            });
            unpadded.push(TraceEvent {
                core_id: 1,
                pc: 0x2000,
                kind: EventKind::Store { addr: 0x40_0008, size: 8 },
            });

            padded.push(TraceEvent {
                core_id: 0,
                pc: 0x2000,
                kind: EventKind::Store { addr: 0x40_0000, size: 8 },
            });
            padded.push(TraceEvent {
                core_id: 1,
                pc: 0x2000,
                kind: EventKind::Store { addr: 0x40_0040, size: 8 },
            });
        }

        let r_unpadded = simulate_system(&profile, &cfg, &unpadded).unwrap();
        let r_padded = simulate_system(&profile, &cfg, &padded).unwrap();

        assert!(r_unpadded.memory.false_sharing_events > 50);
        assert!(r_unpadded.breakdown.coherence_stall_cycles > 0);
        assert_eq!(r_padded.memory.false_sharing_events, 0);
        assert_eq!(r_padded.breakdown.coherence_stall_cycles, 0);
        assert!(r_unpadded.total_cycles > r_padded.total_cycles * 3);
    }
}
