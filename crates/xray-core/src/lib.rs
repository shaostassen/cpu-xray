#![no_std]
//! Dependency-free, deterministic microarchitecture simulation core.
//!
//! No I/O, no wall-clock timers, and no OS randomness are permitted in this crate;
//! every state transition is driven strictly by caller-supplied trace events.

extern crate alloc;

pub mod branch;
pub mod cache;
pub mod coherence;
pub mod hierarchy;
pub mod pipeline;
pub mod prefetch;
pub mod probe;
pub mod trace_io;

use alloc::vec::Vec;

/// Kind of architectural event emitted by an instrumented kernel trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    Load { addr: u64, size: u8 },
    /// Load whose address depends on the previous load's result (pointer chase, MLP = 1).
    DependentLoad { addr: u64, size: u8 },
    Store { addr: u64, size: u8 },
    Branch { pc: u64, target: u64, taken: bool },
    Compute { cycles: u16 },
}

/// Single deterministic trace event with program counter and logical core id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TraceEvent {
    pub core_id: u8,
    pub pc: u64,
    pub kind: EventKind,
}

/// Cache geometry for a single level in the memory hierarchy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheLevelConfig {
    pub size_bytes: usize,
    pub line_bytes: usize,
    pub ways: usize,
    pub hit_latency_cycles: u32,
}

impl CacheLevelConfig {
    /// Returns the number of cache sets for this geometry, or `None` if invalid.
    #[must_use]
    pub const fn num_sets(&self) -> Option<usize> {
        let denom = self.line_bytes.saturating_mul(self.ways);
        if denom == 0
            || !self.line_bytes.is_power_of_two()
            || !self.ways.is_power_of_two()
            || self.ways > 64
            || !self.size_bytes.is_multiple_of(denom)
        {
            return None;
        }
        let sets = self.size_bytes / denom;
        if sets.is_power_of_two() {
            Some(sets)
        } else {
            None
        }
    }
}

/// Fixed hardware profile used to predict silicon behavior without per-kernel tuning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HardwareProfile {
    pub name: &'static str,
    pub l1d: CacheLevelConfig,
    pub l2: CacheLevelConfig,
    pub dram_latency_cycles: u32,
    pub coherence_hit_latency_cycles: u32,
    pub branch_mispredict_penalty_cycles: u32,
    pub mshr_count: usize,
    pub issue_width: u8,
}

impl HardwareProfile {
    /// Approximate Apple Silicon M2 P-core data-cache parameters (64 B lines, 128 KiB L1d, 16 MiB shared L2).
    pub const M2_APPROX: Self = Self {
        name: "m2_approx",
        l1d: CacheLevelConfig {
            size_bytes: 128 * 1024,
            line_bytes: 64,
            ways: 8,
            hit_latency_cycles: 3,
        },
        l2: CacheLevelConfig {
            size_bytes: 16 * 1024 * 1024,
            line_bytes: 64,
            ways: 16,
            hit_latency_cycles: 18,
        },
        dram_latency_cycles: 110,
        coherence_hit_latency_cycles: 28,
        branch_mispredict_penalty_cycles: 14,
        mshr_count: 16,
        issue_width: 6,
    };

    /// Approximate x86_64 server core parameters (64 B lines, 32 KiB L1d, 1 MiB L2).
    pub const X86_SERVER_APPROX: Self = Self {
        name: "x86_server_approx",
        l1d: CacheLevelConfig {
            size_bytes: 32 * 1024,
            line_bytes: 64,
            ways: 8,
            hit_latency_cycles: 4,
        },
        l2: CacheLevelConfig {
            size_bytes: 1024 * 1024,
            line_bytes: 64,
            ways: 16,
            hit_latency_cycles: 14,
        },
        dram_latency_cycles: 180,
        coherence_hit_latency_cycles: 45,
        branch_mispredict_penalty_cycles: 18,
        mshr_count: 12,
        issue_width: 4,
    };

    /// Validates all cache geometries and pipeline bounds in the profile.
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        self.l1d.num_sets().is_some()
            && self.l2.num_sets().is_some()
            && self.mshr_count > 0
            && self.issue_width > 0
    }
}

/// Reason a comparison or attribution claim is withheld.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalReason {
    EmptyTrace,
    InvalidProfile,
    VarianceExceedsDelta,
    CodegenDrift,
}

/// Minimal summary produced from scanning a trace (expanded in Epic 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TraceSummary {
    pub loads: u64,
    pub stores: u64,
    pub branches: u64,
    pub compute_ops: u64,
}

/// Inspects a trace against a validated hardware profile without allocating side effects.
pub fn summarize_trace(profile: &HardwareProfile, events: &[TraceEvent]) -> Result<TraceSummary, RefusalReason> {
    if !profile.is_valid() {
        return Err(RefusalReason::InvalidProfile);
    }
    if events.is_empty() {
        return Err(RefusalReason::EmptyTrace);
    }

    let mut summary = TraceSummary {
        loads: 0,
        stores: 0,
        branches: 0,
        compute_ops: 0,
    };

    for ev in events {
        match ev.kind {
            EventKind::Load { .. } | EventKind::DependentLoad { .. } => summary.loads += 1,
            EventKind::Store { .. } => summary.stores += 1,
            EventKind::Branch { .. } => summary.branches += 1,
            EventKind::Compute { .. } => summary.compute_ops += 1,
        }
    }

    Ok(summary)
}

/// Helper to construct a compact synthetic trace in tests and callers.
#[must_use]
pub fn collect_addrs(events: &[TraceEvent]) -> Vec<u64> {
    events
        .iter()
        .filter_map(|e| match e.kind {
            EventKind::Load { addr, .. }
            | EventKind::DependentLoad { addr, .. }
            | EventKind::Store { addr, .. } => Some(addr),
            EventKind::Branch { .. } | EventKind::Compute { .. } => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn preset_profiles_have_power_of_two_geometries() {
        assert!(HardwareProfile::M2_APPROX.is_valid());
        assert!(HardwareProfile::X86_SERVER_APPROX.is_valid());
        assert_eq!(HardwareProfile::M2_APPROX.l1d.num_sets(), Some(256));
        assert_eq!(HardwareProfile::X86_SERVER_APPROX.l1d.num_sets(), Some(64));
    }

    #[test]
    fn invalid_geometry_is_refused() {
        let mut bad = HardwareProfile::M2_APPROX;
        bad.l1d.line_bytes = 48;
        let events = [TraceEvent {
            core_id: 0,
            pc: 0x1000,
            kind: EventKind::Load { addr: 0x40, size: 8 },
        }];
        assert_eq!(summarize_trace(&bad, &events), Err(RefusalReason::InvalidProfile));
    }

    #[test]
    fn empty_trace_is_refused() {
        assert_eq!(
            summarize_trace(&HardwareProfile::M2_APPROX, &[]),
            Err(RefusalReason::EmptyTrace)
        );
    }

    #[test]
    fn trace_summary_counts_events_deterministically() {
        let events = vec![
            TraceEvent {
                core_id: 0,
                pc: 0x1000,
                kind: EventKind::Load { addr: 0x100, size: 8 },
            },
            TraceEvent {
                core_id: 0,
                pc: 0x1004,
                kind: EventKind::Branch {
                    pc: 0x1004,
                    target: 0x1020,
                    taken: true,
                },
            },
            TraceEvent {
                core_id: 0,
                pc: 0x1020,
                kind: EventKind::Store { addr: 0x200, size: 4 },
            },
        ];
        let summary = summarize_trace(&HardwareProfile::M2_APPROX, &events).expect("valid trace");
        assert_eq!(
            summary,
            TraceSummary {
                loads: 1,
                stores: 1,
                branches: 1,
                compute_ops: 0,
            }
        );
        assert_eq!(collect_addrs(&events), vec![0x100, 0x200]);
    }
}
