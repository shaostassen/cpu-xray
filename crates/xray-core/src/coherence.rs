use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::cache::{CacheStats, MesiState, ReplacementPolicy, SetAssociativeCache};
use crate::prefetch::{HardwarePrefetcher, MAX_PREFETCH_TARGETS, PrefetchMode, PrefetchStats};
use crate::{HardwareProfile, RefusalReason};

/// Maximum logical cores supported by a single simulation run.
pub const MAX_CORES: usize = 16;

/// Prefetch fill initiated by a demand access, with its backing fill latency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrefetchFill {
    pub line_addr: u64,
    pub latency_cycles: u32,
    pub from_dram: bool,
}

/// Latency & classification returned for each single-line demand access.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryAccessResult {
    pub l1_cycles: u32,
    pub l2_cycles: u32,
    pub dram_cycles: u32,
    pub coherence_cycles: u32,
    pub hit_l1: bool,
    pub hit_l2: bool,
    pub coherence_stall: bool,
}

impl MemoryAccessResult {
    #[must_use]
    pub const fn total_cycles(&self) -> u32 {
        self.l1_cycles + self.l2_cycles + self.dram_cycles + self.coherence_cycles
    }
}

/// Coherence & memory-system wide counters across all cores.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CoherenceStats {
    pub per_core_l1: Vec<CacheStats>,
    pub shared_l2: CacheStats,
    pub prefetcher: PrefetchStats,
    pub dram_reads: u64,
    pub dram_writes: u64,
    pub coherence_invalidations: u64,
    pub coherence_wb_interventions: u64,
    pub false_sharing_events: u64,
    pub true_sharing_events: u64,
    pub split_line_accesses: u64,
}

#[derive(Debug, Clone, Copy, Default)]
struct LastWriterInfo {
    core_id: u8,
    byte_mask: u64,
}

/// Multi-core private-L1d + shared-L2 MESI cache hierarchy with per-core prefetching.
#[derive(Debug, Clone)]
pub struct CoherentMemorySystem {
    profile: HardwareProfile,
    l1s: Vec<SetAssociativeCache>,
    prefetchers: Vec<HardwarePrefetcher>,
    l2: SetAssociativeCache,
    last_writer: BTreeMap<u64, LastWriterInfo>,
    prefetch_stats: PrefetchStats,
    dram_reads: u64,
    dram_writes: u64,
    coherence_invalidations: u64,
    coherence_wb_interventions: u64,
    false_sharing_events: u64,
    true_sharing_events: u64,
    split_line_accesses: u64,
}

impl CoherentMemorySystem {
    /// Creates a coherent system with `num_cores` (`1..=MAX_CORES`) private L1d caches and one shared L2.
    pub fn new(
        profile: HardwareProfile,
        num_cores: usize,
        policy: ReplacementPolicy,
        prefetch_mode: PrefetchMode,
    ) -> Result<Self, RefusalReason> {
        if !profile.is_valid() || num_cores == 0 || num_cores > MAX_CORES {
            return Err(RefusalReason::InvalidProfile);
        }

        let mut l1s = Vec::with_capacity(num_cores);
        let mut prefetchers = Vec::with_capacity(num_cores);
        for _ in 0..num_cores {
            l1s.push(SetAssociativeCache::new(profile.l1d, policy)?);
            prefetchers.push(HardwarePrefetcher::new(prefetch_mode, profile.l1d.line_bytes));
        }
        let l2 = SetAssociativeCache::new(profile.l2, policy)?;

        Ok(Self {
            profile,
            l1s,
            prefetchers,
            l2,
            last_writer: BTreeMap::new(),
            prefetch_stats: PrefetchStats::default(),
            dram_reads: 0,
            dram_writes: 0,
            coherence_invalidations: 0,
            coherence_wb_interventions: 0,
            false_sharing_events: 0,
            true_sharing_events: 0,
            split_line_accesses: 0,
        })
    }

    /// Executes a load or store on `core_id`, returning both the demand latency and any issued prefetch fills.
    pub fn access_detailed(
        &mut self,
        core_id: u8,
        pc: u64,
        addr: u64,
        size: u8,
        is_write: bool,
    ) -> Result<(MemoryAccessResult, [Option<PrefetchFill>; MAX_PREFETCH_TARGETS]), RefusalReason> {
        let core_idx = usize::from(core_id);
        if core_idx >= self.l1s.len() {
            return Err(RefusalReason::InvalidProfile);
        }

        let len = u64::from(size.max(1));
        let line_bytes = self.profile.l1d.line_bytes as u64;
        let first_line = addr / line_bytes;
        let last_line = addr.saturating_add(len - 1) / line_bytes;

        if last_line > first_line {
            self.split_line_accesses += 1;
        }

        let mut combined = MemoryAccessResult::default();
        let mut all_l1_hits = true;
        for line in first_line..=last_line {
            let line_addr = line * line_bytes;
            let byte_mask = compute_line_byte_mask(addr, len, line_addr, line_bytes);
            let res = self.access_single_line(core_idx, pc, line_addr, byte_mask, is_write);
            combined.l1_cycles += res.l1_cycles;
            combined.l2_cycles += res.l2_cycles;
            combined.dram_cycles += res.dram_cycles;
            combined.coherence_cycles += res.coherence_cycles;
            all_l1_hits &= res.hit_l1;
            combined.hit_l2 = combined.hit_l2 || res.hit_l2;
            combined.coherence_stall = combined.coherence_stall || res.coherence_stall;
        }
        combined.hit_l1 = all_l1_hits;

        // Trigger prefetcher once per architectural access (using demand line outcome).
        let targets = self.prefetchers[core_idx].on_access(pc, addr, !combined.hit_l1);
        let mut fills = [None; MAX_PREFETCH_TARGETS];
        for (slot_idx, target_line) in targets.into_iter().enumerate() {
            if let Some(line_addr) = target_line {
                fills[slot_idx] = self.issue_prefetch(core_idx, line_addr);
            }
        }

        Ok((combined, fills))
    }

    /// Executes a load or store on `core_id`, splitting unaligned accesses across cache-line boundaries.
    pub fn access(
        &mut self,
        core_id: u8,
        pc: u64,
        addr: u64,
        size: u8,
        is_write: bool,
    ) -> Result<MemoryAccessResult, RefusalReason> {
        let (res, _) = self.access_detailed(core_id, pc, addr, size, is_write)?;
        Ok(res)
    }

    /// Read-only access to a core's L1d cache for set/way heatmap snapshots.
    #[must_use]
    pub fn l1_cache(&self, core_idx: usize) -> Option<&SetAssociativeCache> {
        self.l1s.get(core_idx)
    }

    /// Returns a snapshot of coherence, cache, and prefetcher counters.
    #[must_use]
    pub fn stats(&self) -> CoherenceStats {
        let mut unused_prefetches = 0u64;
        let per_core_l1 = self
            .l1s
            .iter()
            .map(|c| {
                let st = c.stats();
                unused_prefetches += st.unused_prefetch_evictions;
                st
            })
            .collect();

        let mut prefetcher = self.prefetch_stats;
        prefetcher.unused_evictions = unused_prefetches;

        CoherenceStats {
            per_core_l1,
            shared_l2: self.l2.stats(),
            prefetcher,
            dram_reads: self.dram_reads,
            dram_writes: self.dram_writes,
            coherence_invalidations: self.coherence_invalidations,
            coherence_wb_interventions: self.coherence_wb_interventions,
            false_sharing_events: self.false_sharing_events,
            true_sharing_events: self.true_sharing_events,
            split_line_accesses: self.split_line_accesses,
        }
    }

    fn access_single_line(
        &mut self,
        core_idx: usize,
        _pc: u64,
        line_aligned_addr: u64,
        byte_mask: u64,
        is_write: bool,
    ) -> MemoryAccessResult {
        let mut result = MemoryAccessResult {
            l1_cycles: self.profile.l1d.hit_latency_cycles,
            ..MemoryAccessResult::default()
        };

        let local_state = self.l1s[core_idx].line_state(line_aligned_addr);

        match (local_state, is_write) {
            // Clean or dirty read hit, or write hit in Exclusive/Modified: zero coherence traffic.
            (Some(MesiState::Modified | MesiState::Exclusive), _)
            | (Some(MesiState::Shared), false) => {
                let outcome = self.l1s[core_idx].access_line(line_aligned_addr, is_write);
                if outcome.useful_prefetch_hit {
                    self.prefetch_stats.useful_hits += 1;
                }
                if is_write {
                    self.record_write(core_idx as u8, line_aligned_addr, byte_mask);
                }
                result.hit_l1 = true;
                return result;
            }
            // Write hit on a Shared line -> Read-For-Ownership upgrade, invalidate peers.
            (Some(MesiState::Shared), true) => {
                let outcome = self.l1s[core_idx].access_line(line_aligned_addr, true);
                if outcome.useful_prefetch_hit {
                    self.prefetch_stats.useful_hits += 1;
                }
                let (invs, _) =
                    self.invalidate_peers(core_idx, line_aligned_addr, byte_mask);
                self.record_write(core_idx as u8, line_aligned_addr, byte_mask);
                result.hit_l1 = true;
                if invs > 0 {
                    result.coherence_stall = true;
                    result.coherence_cycles = self.profile.coherence_hit_latency_cycles;
                }
                return result;
            }
            // L1 miss (None or Invalid).
            _ => {}
        }

        // Probe local L1 as a demand miss without allocating yet, then resolve coherence / L2 / DRAM.
        let miss_probe = self.l1s[core_idx].access_line(line_aligned_addr, is_write);
        if let Some(evicted_dirty_line_addr) = miss_probe.evicted_dirty_line_addr
            && self.l2.writeback_line(evicted_dirty_line_addr).is_some()
        {
            self.dram_writes += 1;
        }

        if is_write {
            let (invs, had_dirty_peer) =
                self.invalidate_peers(core_idx, line_aligned_addr, byte_mask);
            self.l1s[core_idx].set_line_state(line_aligned_addr, MesiState::Modified);
            self.record_write(core_idx as u8, line_aligned_addr, byte_mask);

            if had_dirty_peer || invs > 0 {
                result.coherence_stall = true;
                result.coherence_cycles = self.profile.coherence_hit_latency_cycles;
                return result;
            }
        } else {
            let (peer_had_line, had_dirty_peer) =
                self.downgrade_peers_for_read(core_idx, line_aligned_addr, byte_mask);

            if peer_had_line {
                self.l1s[core_idx].set_line_state(line_aligned_addr, MesiState::Shared);
                result.coherence_stall = true;
                result.coherence_cycles = self.profile.coherence_hit_latency_cycles;
                if had_dirty_peer {
                    // Dirty peer forwards line and updates L2.
                    let line_idx = line_aligned_addr / self.profile.l1d.line_bytes as u64;
                    if self.l2.writeback_line(line_idx).is_some() {
                        self.dram_writes += 1;
                    }
                }
                return result;
            }
            self.l1s[core_idx].set_line_state(line_aligned_addr, MesiState::Exclusive);
        }

        // Fall back to shared L2 -> DRAM.
        let l2_out = self.l2.access_line(line_aligned_addr, false);
        result.l2_cycles = self.profile.l2.hit_latency_cycles;
        if l2_out.hit {
            result.hit_l2 = true;
        } else {
            if l2_out.evicted_dirty_line_addr.is_some() {
                self.dram_writes += 1;
            }
            self.dram_reads += 1;
            result.dram_cycles = self.profile.dram_latency_cycles;
        }
        result
    }

    fn issue_prefetch(&mut self, core_idx: usize, line_aligned_addr: u64) -> Option<PrefetchFill> {
        // Never prefetch if already present in this core's L1 or held Modified by a peer (avoid spurious coherence churn).
        if self.l1s[core_idx].contains_line(line_aligned_addr) {
            self.prefetch_stats.redundant_skips += 1;
            return None;
        }

        let peer_holds = self
            .l1s
            .iter()
            .enumerate()
            .any(|(idx, c)| idx != core_idx && c.contains_line(line_aligned_addr));
        if peer_holds {
            self.prefetch_stats.redundant_skips += 1;
            return None;
        }

        let (installed, evicted_dirty_line_addr) =
            self.l1s[core_idx].install_prefetch(line_aligned_addr);
        if !installed {
            self.prefetch_stats.redundant_skips += 1;
            return None;
        }

        self.prefetch_stats.issued += 1;
        if let Some(evicted) = evicted_dirty_line_addr
            && self.l2.writeback_line(evicted).is_some()
        {
            self.dram_writes += 1;
        }

        let l2_out = self.l2.access_line(line_aligned_addr, false);
        let (latency_cycles, from_dram) = if l2_out.hit {
            (self.profile.l2.hit_latency_cycles, false)
        } else {
            if l2_out.evicted_dirty_line_addr.is_some() {
                self.dram_writes += 1;
            }
            self.dram_reads += 1;
            (
                self.profile.l2.hit_latency_cycles + self.profile.dram_latency_cycles,
                true,
            )
        };

        Some(PrefetchFill {
            line_addr: line_aligned_addr,
            latency_cycles,
            from_dram,
        })
    }

    fn invalidate_peers(
        &mut self,
        writer_core: usize,
        line_aligned_addr: u64,
        byte_mask: u64,
    ) -> (u64, bool) {
        let mut invalidated = 0u64;
        let mut had_dirty = false;

        for (idx, cache) in self.l1s.iter_mut().enumerate() {
            if idx == writer_core {
                continue;
            }
            if let Some(prev) = cache.invalidate_line(line_aligned_addr) {
                invalidated += 1;
                if matches!(prev, MesiState::Modified) {
                    had_dirty = true;
                }
            }
        }

        if invalidated > 0 {
            self.coherence_invalidations += invalidated;
            if had_dirty {
                self.coherence_wb_interventions += 1;
            }
            self.classify_sharing(writer_core as u8, line_aligned_addr, byte_mask);
        }
        (invalidated, had_dirty)
    }

    fn downgrade_peers_for_read(
        &mut self,
        reader_core: usize,
        line_aligned_addr: u64,
        byte_mask: u64,
    ) -> (bool, bool) {
        let mut peer_had_line = false;
        let mut had_dirty = false;

        for (idx, cache) in self.l1s.iter_mut().enumerate() {
            if idx == reader_core {
                continue;
            }
            if let Some(prev) = cache.line_state(line_aligned_addr) {
                peer_had_line = true;
                if matches!(prev, MesiState::Modified) {
                    had_dirty = true;
                }
                if !matches!(prev, MesiState::Shared) {
                    cache.set_line_state(line_aligned_addr, MesiState::Shared);
                }
            }
        }

        if had_dirty {
            self.coherence_wb_interventions += 1;
            self.classify_sharing(reader_core as u8, line_aligned_addr, byte_mask);
        }
        (peer_had_line, had_dirty)
    }

    fn record_write(&mut self, core_id: u8, line_aligned_addr: u64, byte_mask: u64) {
        self.last_writer
            .entry(line_aligned_addr)
            .and_modify(|info| {
                if info.core_id == core_id {
                    info.byte_mask |= byte_mask;
                } else {
                    info.core_id = core_id;
                    info.byte_mask = byte_mask;
                }
            })
            .or_insert(LastWriterInfo { core_id, byte_mask });
    }

    fn classify_sharing(&mut self, core_id: u8, line_aligned_addr: u64, byte_mask: u64) {
        if let Some(prev) = self.last_writer.get(&line_aligned_addr)
            && prev.core_id != core_id
        {
            if (prev.byte_mask & byte_mask) == 0 {
                self.false_sharing_events += 1;
            } else {
                self.true_sharing_events += 1;
            }
        }
    }
}

fn compute_line_byte_mask(addr: u64, len: u64, line_addr: u64, line_bytes: u64) -> u64 {
    let line_end = line_addr.saturating_add(line_bytes);
    let access_end = addr.saturating_add(len);
    let start = addr.max(line_addr) - line_addr;
    let end = access_end.min(line_end) - line_addr;
    if end <= start {
        return 0;
    }

    let mut mask = 0u64;
    for b in start..end {
        let bit = ((b * 64) / line_bytes).min(63);
        mask |= 1u64 << bit;
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_line_prefetcher_halves_sequential_l1_misses() {
        let profile = HardwareProfile::M2_APPROX;
        let mut no_pf = CoherentMemorySystem::new(
            profile,
            1,
            ReplacementPolicy::TreePlru,
            PrefetchMode::Disabled,
        )
        .unwrap();
        let mut with_pf = CoherentMemorySystem::new(
            profile,
            1,
            ReplacementPolicy::TreePlru,
            PrefetchMode::NextLine,
        )
        .unwrap();

        // Stream 16 sequential cache lines inside one 4 KiB page (0x10_0000..0x10_0400).
        for i in 0..16u64 {
            let addr = 0x10_0000 + i * 64;
            no_pf.access(0, 0x1000, addr, 8, false).unwrap();
            with_pf.access(0, 0x1000, addr, 8, false).unwrap();
        }

        let s0 = no_pf.stats();
        let s1 = with_pf.stats();
        assert_eq!(s0.per_core_l1[0].misses, 16);
        assert_eq!(s1.per_core_l1[0].misses, 8);
        assert_eq!(s1.prefetcher.useful_hits, 8);
        assert_eq!(s1.prefetcher.unused_evictions, 0);
    }

    #[test]
    fn false_sharing_on_same_line_is_distinguished_from_padded_and_true_sharing() {
        let profile = HardwareProfile::X86_SERVER_APPROX;

        // Case A: Core 0 writes bytes 0..8, Core 1 writes bytes 8..16 on the SAME 64 B line.
        let mut false_sys = CoherentMemorySystem::new(
            profile,
            2,
            ReplacementPolicy::Lru,
            PrefetchMode::Disabled,
        )
        .unwrap();
        for _ in 0..10 {
            false_sys.access(0, 0x1000, 0x20_0000, 8, true).unwrap();
            false_sys.access(1, 0x1000, 0x20_0008, 8, true).unwrap();
        }
        let fs = false_sys.stats();
        assert!(fs.coherence_invalidations >= 18);
        assert!(fs.false_sharing_events >= 18);
        assert_eq!(fs.true_sharing_events, 0);

        // Case B: Padded to distinct 64 B cache lines (0x20_0000 vs 0x20_0040) -> zero coherence traffic.
        let mut padded_sys = CoherentMemorySystem::new(
            profile,
            2,
            ReplacementPolicy::Lru,
            PrefetchMode::Disabled,
        )
        .unwrap();
        for _ in 0..10 {
            padded_sys.access(0, 0x1000, 0x20_0000, 8, true).unwrap();
            padded_sys.access(1, 0x1000, 0x20_0040, 8, true).unwrap();
        }
        let ps = padded_sys.stats();
        assert_eq!(ps.coherence_invalidations, 0);
        assert_eq!(ps.false_sharing_events, 0);
        assert_eq!(ps.true_sharing_events, 0);

        // Case C: True sharing on exact same bytes (0x20_0000).
        let mut true_sys = CoherentMemorySystem::new(
            profile,
            2,
            ReplacementPolicy::Lru,
            PrefetchMode::Disabled,
        )
        .unwrap();
        for _ in 0..10 {
            true_sys.access(0, 0x1000, 0x20_0000, 8, true).unwrap();
            true_sys.access(1, 0x1000, 0x20_0000, 8, true).unwrap();
        }
        let ts = true_sys.stats();
        assert!(ts.true_sharing_events >= 18);
        assert_eq!(ts.false_sharing_events, 0);
    }
}
