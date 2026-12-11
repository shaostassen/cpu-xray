use crate::cache::{CacheStats, ReplacementPolicy, SetAssociativeCache};
use crate::{EventKind, HardwareProfile, RefusalReason, TraceEvent};

/// Aggregated statistics from simulating a trace through L1d -> L2 -> DRAM.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HierarchyStats {
    pub l1d: CacheStats,
    pub l2: CacheStats,
    pub dram_reads: u64,
    pub dram_writes: u64,
    pub split_line_accesses: u64,
    /// Additive unoverlapped memory cycles (no prefetcher or MLP/OoO overlap yet).
    pub unoverlapped_mem_cycles: u64,
    pub compute_cycles: u64,
}

/// Deterministic two-level non-inclusive write-back data cache hierarchy (L1d -> L2 -> DRAM).
#[derive(Debug, Clone)]
pub struct CacheHierarchy {
    profile: HardwareProfile,
    l1d: SetAssociativeCache,
    l2: SetAssociativeCache,
    dram_reads: u64,
    dram_writes: u64,
    split_line_accesses: u64,
    unoverlapped_mem_cycles: u64,
    compute_cycles: u64,
}

impl CacheHierarchy {
    /// Builds a validated L1d + L2 hierarchy using the specified replacement policy.
    pub fn new(profile: HardwareProfile, policy: ReplacementPolicy) -> Result<Self, RefusalReason> {
        if !profile.is_valid() {
            return Err(RefusalReason::InvalidProfile);
        }
        let l1d = SetAssociativeCache::new(profile.l1d, policy)?;
        let l2 = SetAssociativeCache::new(profile.l2, policy)?;
        Ok(Self {
            profile,
            l1d,
            l2,
            dram_reads: 0,
            dram_writes: 0,
            split_line_accesses: 0,
            unoverlapped_mem_cycles: 0,
            compute_cycles: 0,
        })
    }

    /// Feeds one architectural trace event into the hierarchy.
    pub fn step(&mut self, event: TraceEvent) {
        match event.kind {
            EventKind::Load { addr, size } | EventKind::DependentLoad { addr, size } => {
                self.access_bytes(addr, size, false);
            }
            EventKind::Store { addr, size } => self.access_bytes(addr, size, true),
            EventKind::Branch { .. } => {}
            EventKind::Compute { cycles } => {
                self.compute_cycles += u64::from(cycles);
            }
        }
    }

    /// Returns a snapshot of all hierarchy counters.
    #[must_use]
    pub fn stats(&self) -> HierarchyStats {
        HierarchyStats {
            l1d: self.l1d.stats(),
            l2: self.l2.stats(),
            dram_reads: self.dram_reads,
            dram_writes: self.dram_writes,
            split_line_accesses: self.split_line_accesses,
            unoverlapped_mem_cycles: self.unoverlapped_mem_cycles,
            compute_cycles: self.compute_cycles,
        }
    }

    fn access_bytes(&mut self, addr: u64, size: u8, is_write: bool) {
        let len = u64::from(size.max(1));
        let line_bytes = self.profile.l1d.line_bytes as u64;
        let first_line = addr / line_bytes;
        let last_line = addr.saturating_add(len - 1) / line_bytes;

        if last_line > first_line {
            self.split_line_accesses += 1;
        }

        for line in first_line..=last_line {
            self.access_single_line(line * line_bytes, is_write);
        }
    }

    fn access_single_line(&mut self, line_aligned_addr: u64, is_write: bool) {
        let l1_out = self.l1d.access_line(line_aligned_addr, is_write);
        self.unoverlapped_mem_cycles += u64::from(self.profile.l1d.hit_latency_cycles);

        if l1_out.hit {
            return;
        }

        if let Some(evicted_line_addr) = l1_out.evicted_dirty_line_addr
            && self.l2.writeback_line(evicted_line_addr).is_some()
        {
            self.dram_writes += 1;
        }

        let l2_out = self.l2.access_line(line_aligned_addr, false);
        self.unoverlapped_mem_cycles += u64::from(self.profile.l2.hit_latency_cycles);

        if !l2_out.hit {
            if l2_out.evicted_dirty_line_addr.is_some() {
                self.dram_writes += 1;
            }
            self.dram_reads += 1;
            self.unoverlapped_mem_cycles += u64::from(self.profile.dram_latency_cycles);
        }
    }
}

/// Runs a full trace through a fresh `CacheHierarchy`.
pub fn simulate_hierarchy(
    profile: &HardwareProfile,
    policy: ReplacementPolicy,
    events: &[TraceEvent],
) -> Result<HierarchyStats, RefusalReason> {
    if events.is_empty() {
        return Err(RefusalReason::EmptyTrace);
    }
    let mut sim = CacheHierarchy::new(*profile, policy)?;
    for &ev in events {
        sim.step(ev);
    }
    Ok(sim.stats())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CacheLevelConfig;
    use alloc::vec::Vec;

    fn test_profile(l1_kb: usize, l2_kb: usize) -> HardwareProfile {
        HardwareProfile {
            name: "test_hierarchy",
            l1d: CacheLevelConfig {
                size_bytes: l1_kb * 1024,
                line_bytes: 64,
                ways: 4,
                hit_latency_cycles: 3,
            },
            l2: CacheLevelConfig {
                size_bytes: l2_kb * 1024,
                line_bytes: 64,
                ways: 8,
                hit_latency_cycles: 14,
            },
            dram_latency_cycles: 120,
            coherence_hit_latency_cycles: 28,
            branch_mispredict_penalty_cycles: 14,
            mshr_count: 8,
            issue_width: 4,
        }
    }

    fn sequential_working_set_trace(bytes: usize, passes: usize) -> Vec<TraceEvent> {
        let mut events = Vec::new();
        for _ in 0..passes {
            for offset in (0..bytes).step_by(64) {
                events.push(TraceEvent {
                    core_id: 0,
                    pc: 0x1000,
                    kind: EventKind::Load {
                        addr: 0x10_0000 + offset as u64,
                        size: 8,
                    },
                });
            }
        }
        events
    }

    #[test]
    fn capacity_cliff_separates_l1_resident_l2_resident_and_dram_resident() {
        // L1d = 16 KiB, L2 = 64 KiB.
        let profile = test_profile(16, 64);

        // 8 KiB fits in L1d: 1 pass cold misses (128), next 3 passes hit 100% in L1d.
        let ws_l1 = sequential_working_set_trace(8 * 1024, 4);
        let s_l1 = simulate_hierarchy(&profile, ReplacementPolicy::Lru, &ws_l1).unwrap();
        assert_eq!(s_l1.l1d.misses, 128);
        assert_eq!(s_l1.l2.misses, 128);
        assert_eq!(s_l1.dram_reads, 128);

        // 32 KiB exceeds L1d (16 KiB) but fits in L2 (64 KiB):
        // L1d misses every access across all 4 passes, while L2 misses only pass 1!
        let ws_l2 = sequential_working_set_trace(32 * 1024, 4);
        let s_l2 = simulate_hierarchy(&profile, ReplacementPolicy::Lru, &ws_l2).unwrap();
        assert_eq!(s_l2.l1d.misses, 512 * 4);
        assert_eq!(s_l2.l2.misses, 512);
        assert_eq!(s_l2.dram_reads, 512);

        // 128 KiB exceeds L2 (64 KiB): both L1d and L2 miss across all 4 passes.
        let ws_dram = sequential_working_set_trace(128 * 1024, 4);
        let s_dram = simulate_hierarchy(&profile, ReplacementPolicy::Lru, &ws_dram).unwrap();
        assert_eq!(s_dram.l1d.misses, 2048 * 4);
        assert_eq!(s_dram.l2.misses, 2048 * 4);
        assert_eq!(s_dram.dram_reads, 2048 * 4);
    }

    #[test]
    fn unaligned_access_crossing_line_boundary_triggers_split_access() {
        let profile = test_profile(16, 64);
        let events = [TraceEvent {
            core_id: 0,
            pc: 0x2000,
            // Starts at byte 60 of line 0, size 8 -> spans bytes 60..68 (lines 0 and 1).
            kind: EventKind::Load { addr: 60, size: 8 },
        }];
        let stats = simulate_hierarchy(&profile, ReplacementPolicy::Lru, &events).unwrap();
        assert_eq!(stats.split_line_accesses, 1);
        assert_eq!(stats.l1d.accesses, 2);
        assert_eq!(stats.dram_reads, 2);
    }

    #[test]
    fn l1_dirty_eviction_writes_back_to_l2_and_eventually_dram() {
        // Tiny 2-way, 1-set L1 (128 B), 2-way, 1-set L2 (128 B).
        let profile = HardwareProfile {
            name: "tiny_wb",
            l1d: CacheLevelConfig {
                size_bytes: 128,
                line_bytes: 64,
                ways: 2,
                hit_latency_cycles: 1,
            },
            l2: CacheLevelConfig {
                size_bytes: 128,
                line_bytes: 64,
                ways: 2,
                hit_latency_cycles: 5,
            },
            dram_latency_cycles: 50,
            coherence_hit_latency_cycles: 12,
            branch_mispredict_penalty_cycles: 8,
            mshr_count: 4,
            issue_width: 4,
        };
        let events = [
            // Store to lines 0, 1, 2 -> line 0 evicted dirty from L1 to L2 (0 DRAM writes yet).
            TraceEvent {
                core_id: 0,
                pc: 0x10,
                kind: EventKind::Store { addr: 0x000, size: 8 },
            },
            TraceEvent {
                core_id: 0,
                pc: 0x14,
                kind: EventKind::Store { addr: 0x040, size: 8 },
            },
            TraceEvent {
                core_id: 0,
                pc: 0x18,
                kind: EventKind::Store { addr: 0x080, size: 8 },
            },
            // Store to line 3 -> evicts line 1 dirty from L1 to L2; L2 holds {0(dirty), 1, 2},
            // so installing line 1 in L2 evicts line 2 or 0? Wait: L2 saw misses 0,1,2 in order:
            // after 0,1,2 misses L2 holds {1,2}; writeback of 0 evicts 1 (clean in L2),
            // then miss 2 hits L2! On next store (3): L1 evicts 1 (dirty) -> L2 holds {0(dirty), 2},
            // writeback 1 evicts 2 (clean); miss 3 evicts 0 (dirty!) -> dram_writes == 1!
            TraceEvent {
                core_id: 0,
                pc: 0x1c,
                kind: EventKind::Store { addr: 0x0c0, size: 8 },
            },
        ];

        let stats = simulate_hierarchy(&profile, ReplacementPolicy::Lru, &events).unwrap();
        assert_eq!(stats.l1d.dirty_writebacks, 2);
        assert_eq!(stats.dram_writes, 1);
    }
}
