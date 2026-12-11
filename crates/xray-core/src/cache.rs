use alloc::vec;
use alloc::vec::Vec;

use crate::{CacheLevelConfig, RefusalReason};

/// Replacement policy for a set-associative cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplacementPolicy {
    Lru,
    TreePlru,
}

/// MESI coherence state for a cache line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MesiState {
    #[default]
    Invalid,
    Shared,
    Exclusive,
    Modified,
}

/// Read-only view of one cache slot for UI visualization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheSlotView {
    pub way: usize,
    pub valid: bool,
    pub dirty: bool,
    pub prefetched: bool,
    pub mesi: MesiState,
    pub tag: u64,
}

/// Outcome of probing/installing a single cache line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineAccessOutcome {
    pub hit: bool,
    pub useful_prefetch_hit: bool,
    pub evicted_dirty_line_addr: Option<u64>,
}

/// Per-level cache accounting counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub accesses: u64,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub dirty_writebacks: u64,
    pub unused_prefetch_evictions: u64,
}

impl CacheStats {
    /// Miss rate in `[0.0, 1.0]`, or `0.0` when there are no accesses.
    #[must_use]
    pub fn miss_rate(&self) -> f64 {
        if self.accesses == 0 {
            0.0
        } else {
            self.misses as f64 / self.accesses as f64
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct CacheWay {
    valid: bool,
    dirty: bool,
    prefetched: bool,
    mesi: MesiState,
    tag: u64,
    last_used: u64,
}

/// Deterministic set-associative cache supporting LRU and Tree-PLRU replacement.
#[derive(Debug, Clone)]
pub struct SetAssociativeCache {
    config: CacheLevelConfig,
    policy: ReplacementPolicy,
    num_sets: usize,
    offset_bits: u32,
    set_bits: u32,
    ways_log2: u32,
    lines: Vec<CacheWay>,
    /// Binary Tree-PLRU direction bits per set (`ways - 1` bits stored in LSBs of `u64`).
    plru_bits: Vec<u64>,
    clock: u64,
    stats: CacheStats,
}

impl SetAssociativeCache {
    /// Constructs a cache after validating power-of-two geometry and `ways <= 64`.
    pub fn new(config: CacheLevelConfig, policy: ReplacementPolicy) -> Result<Self, RefusalReason> {
        let Some(num_sets) = config.num_sets() else {
            return Err(RefusalReason::InvalidProfile);
        };
        if config.ways == 0 || config.ways > 64 || !config.ways.is_power_of_two() {
            return Err(RefusalReason::InvalidProfile);
        }

        let offset_bits = config.line_bytes.trailing_zeros();
        let set_bits = num_sets.trailing_zeros();
        let ways_log2 = config.ways.trailing_zeros();

        Ok(Self {
            config,
            policy,
            num_sets,
            offset_bits,
            set_bits,
            ways_log2,
            lines: vec![CacheWay::default(); num_sets * config.ways],
            plru_bits: vec![0; num_sets],
            clock: 0,
            stats: CacheStats::default(),
        })
    }

    #[must_use]
    pub const fn config(&self) -> CacheLevelConfig {
        self.config
    }

    #[must_use]
    pub const fn policy(&self) -> ReplacementPolicy {
        self.policy
    }

    #[must_use]
    pub const fn stats(&self) -> CacheStats {
        self.stats
    }

    #[must_use]
    pub const fn num_sets(&self) -> usize {
        self.num_sets
    }

    /// Read-only residency probe used for UI visualization and non-mutating invariant checks.
    #[must_use]
    pub fn contains_line(&self, addr: u64) -> bool {
        self.line_state(addr).is_some()
    }

    /// Returns read-only slot views for all ways in `set_idx`.
    #[must_use]
    pub fn inspect_set(&self, set_idx: usize) -> Vec<CacheSlotView> {
        if set_idx >= self.num_sets {
            return Vec::new();
        }
        let base = set_idx * self.config.ways;
        (0..self.config.ways)
            .map(|w| {
                let s = &self.lines[base + w];
                CacheSlotView {
                    way: w,
                    valid: s.valid,
                    dirty: s.dirty,
                    prefetched: s.prefetched,
                    mesi: s.mesi,
                    tag: s.tag,
                }
            })
            .collect()
    }

    /// Read-only MESI state lookup for a cache line by byte address.
    #[must_use]
    pub fn line_state(&self, addr: u64) -> Option<MesiState> {
        let (_, set_idx, tag) = self.decode_addr(addr);
        let base = set_idx * self.config.ways;
        for w in 0..self.config.ways {
            let slot = &self.lines[base + w];
            if slot.valid && slot.tag == tag {
                return Some(slot.mesi);
            }
        }
        None
    }

    /// Updates the MESI state (and dirty flag if Modified) of a resident line, returning the previous state.
    pub fn set_line_state(&mut self, addr: u64, new_state: MesiState) -> Option<MesiState> {
        let (_, set_idx, tag) = self.decode_addr(addr);
        let base = set_idx * self.config.ways;
        for w in 0..self.config.ways {
            let slot = &mut self.lines[base + w];
            if slot.valid && slot.tag == tag {
                let prev = slot.mesi;
                slot.mesi = new_state;
                slot.dirty = matches!(new_state, MesiState::Modified);
                if matches!(new_state, MesiState::Invalid) {
                    slot.valid = false;
                    slot.prefetched = false;
                }
                return Some(prev);
            }
        }
        None
    }

    /// Invalidates a resident line on a remote coherence request, returning its prior MESI state.
    pub fn invalidate_line(&mut self, addr: u64) -> Option<MesiState> {
        self.set_line_state(addr, MesiState::Invalid)
    }

    /// Installs a line with an explicit MESI state (used by coherence engine), returning any dirty victim line addr.
    pub fn install_with_state(
        &mut self,
        addr: u64,
        state: MesiState,
        is_prefetch: bool,
    ) -> Option<u64> {
        let (_, set_idx, tag) = self.decode_addr(addr);
        self.clock += 1;
        let base = set_idx * self.config.ways;
        for w in 0..self.config.ways {
            let slot = &mut self.lines[base + w];
            if slot.valid && slot.tag == tag {
                slot.mesi = state;
                slot.dirty = matches!(state, MesiState::Modified);
                if !is_prefetch {
                    slot.prefetched = false;
                }
                slot.last_used = self.clock;
                self.touch_plru(set_idx, w);
                return None;
            }
        }
        let victim_way = self.select_victim(set_idx);
        self.install_victim(
            set_idx,
            victim_way,
            tag,
            matches!(state, MesiState::Modified),
            is_prefetch,
            state,
        )
    }

    /// Installs a prefetched line if not already resident; returns `(installed, evicted_dirty_line_addr)`.
    pub fn install_prefetch(&mut self, addr: u64) -> (bool, Option<u64>) {
        if self.contains_line(addr) {
            return (false, None);
        }
        let evicted = self.install_with_state(addr, MesiState::Exclusive, true);
        (true, evicted)
    }

    /// Decomposes a byte address into `(line_addr, set_idx, tag)`.
    #[must_use]
    pub fn decode_addr(&self, addr: u64) -> (u64, usize, u64) {
        let line_addr = addr >> self.offset_bits;
        let set_idx = (line_addr as usize) & (self.num_sets - 1);
        let tag = line_addr >> self.set_bits;
        (line_addr, set_idx, tag)
    }

    fn reconstruct_line_addr(&self, set_idx: usize, tag: u64) -> u64 {
        (tag << self.set_bits) | (set_idx as u64)
    }

    /// Accesses a single cache line by byte address, allocating on miss.
    pub fn access_line(&mut self, addr: u64, is_write: bool) -> LineAccessOutcome {
        let (_, set_idx, tag) = self.decode_addr(addr);
        self.access_decoded(set_idx, tag, is_write, true)
    }

    fn probe_hit(&mut self, set_idx: usize, tag: u64, mark_dirty: bool, clear_prefetch: bool) -> Option<bool> {
        let base = set_idx * self.config.ways;
        for w in 0..self.config.ways {
            let slot = &mut self.lines[base + w];
            if slot.valid && slot.tag == tag {
                if mark_dirty {
                    slot.dirty = true;
                    slot.mesi = MesiState::Modified;
                }
                let was_prefetched = if clear_prefetch && slot.prefetched {
                    slot.prefetched = false;
                    true
                } else {
                    false
                };
                slot.last_used = self.clock;
                self.touch_plru(set_idx, w);
                return Some(was_prefetched);
            }
        }
        None
    }

    fn install_victim(
        &mut self,
        set_idx: usize,
        victim_way: usize,
        tag: u64,
        dirty: bool,
        is_prefetch: bool,
        mesi: MesiState,
    ) -> Option<u64> {
        let idx = set_idx * self.config.ways + victim_way;
        let old = self.lines[idx];
        let evicted_dirty = if old.valid {
            self.stats.evictions += 1;
            if old.prefetched {
                self.stats.unused_prefetch_evictions += 1;
            }
            if old.dirty {
                self.stats.dirty_writebacks += 1;
                Some(self.reconstruct_line_addr(set_idx, old.tag))
            } else {
                None
            }
        } else {
            None
        };

        self.lines[idx] = CacheWay {
            valid: true,
            dirty,
            prefetched: is_prefetch,
            mesi,
            tag,
            last_used: self.clock,
        };
        self.touch_plru(set_idx, victim_way);
        evicted_dirty
    }

    /// Installs or updates a line from an upper-level dirty writeback without counting as a demand miss.
    ///
    /// Returns the evicted dirty line address if a dirty victim had to be displaced.
    pub fn writeback_line(&mut self, line_addr: u64) -> Option<u64> {
        let set_idx = (line_addr as usize) & (self.num_sets - 1);
        let tag = line_addr >> self.set_bits;
        self.clock += 1;

        if self.probe_hit(set_idx, tag, true, false).is_some() {
            return None;
        }

        // Writeback allocates a line on miss (non-inclusive L2 receiving L1 dirty eviction).
        let victim_way = self.select_victim(set_idx);
        self.install_victim(set_idx, victim_way, tag, true, false, MesiState::Modified)
    }

    fn access_decoded(
        &mut self,
        set_idx: usize,
        tag: u64,
        is_write: bool,
        allocate_on_miss: bool,
    ) -> LineAccessOutcome {
        self.clock += 1;
        self.stats.accesses += 1;

        if let Some(useful_prefetch_hit) = self.probe_hit(set_idx, tag, is_write, true) {
            self.stats.hits += 1;
            return LineAccessOutcome {
                hit: true,
                useful_prefetch_hit,
                evicted_dirty_line_addr: None,
            };
        }

        self.stats.misses += 1;
        if !allocate_on_miss {
            return LineAccessOutcome {
                hit: false,
                useful_prefetch_hit: false,
                evicted_dirty_line_addr: None,
            };
        }

        let victim_way = self.select_victim(set_idx);
        let mesi = if is_write {
            MesiState::Modified
        } else {
            MesiState::Exclusive
        };
        let evicted_dirty_line_addr =
            self.install_victim(set_idx, victim_way, tag, is_write, false, mesi);

        LineAccessOutcome {
            hit: false,
            useful_prefetch_hit: false,
            evicted_dirty_line_addr,
        }
    }

    fn select_victim(&self, set_idx: usize) -> usize {
        let base = set_idx * self.config.ways;
        for w in 0..self.config.ways {
            if !self.lines[base + w].valid {
                return w;
            }
        }

        match self.policy {
            ReplacementPolicy::Lru => {
                let mut best_way = 0;
                let mut oldest = self.lines[base].last_used;
                for w in 1..self.config.ways {
                    let used = self.lines[base + w].last_used;
                    if used < oldest {
                        oldest = used;
                        best_way = w;
                    }
                }
                best_way
            }
            ReplacementPolicy::TreePlru => {
                if self.ways_log2 == 0 {
                    return 0;
                }
                let bits = self.plru_bits[set_idx];
                let mut node = 1usize;
                let mut way = 0usize;
                for _ in 0..self.ways_log2 {
                    let dir = ((bits >> (node - 1)) & 1) as usize;
                    way = (way << 1) | dir;
                    node = (node << 1) | dir;
                }
                way
            }
        }
    }

    fn touch_plru(&mut self, set_idx: usize, way: usize) {
        if self.ways_log2 == 0 {
            return;
        }
        let mut bits = self.plru_bits[set_idx];
        let mut node = 1usize;
        for level in 0..self.ways_log2 {
            let shift = self.ways_log2 - 1 - level;
            let dir = (way >> shift) & 1;
            let mask = 1u64 << (node - 1);
            // Point the tree node away from the accessed half.
            if dir == 0 {
                bits |= mask;
            } else {
                bits &= !mask;
            }
            node = (node << 1) | dir;
        }
        self.plru_bits[set_idx] = bits;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_cache(ways: usize, sets: usize, policy: ReplacementPolicy) -> SetAssociativeCache {
        let cfg = CacheLevelConfig {
            size_bytes: ways * sets * 64,
            line_bytes: 64,
            ways,
            hit_latency_cycles: 3,
        };
        SetAssociativeCache::new(cfg, policy).expect("valid tiny cache")
    }

    #[test]
    fn spatial_locality_hits_after_cold_line_fill() {
        let mut cache = tiny_cache(4, 4, ReplacementPolicy::Lru);
        // 8 sequential 8-byte loads inside one 64 B line: 1 cold miss + 7 hits.
        for i in 0..8u64 {
            let outcome = cache.access_line(0x1000 + i * 8, false);
            assert_eq!(outcome.hit, i != 0);
        }
        assert_eq!(cache.stats().hits, 7);
        assert_eq!(cache.stats().misses, 1);
    }

    #[test]
    fn power_of_two_stride_triggers_set_conflict_misses() {
        // 4 sets * 64 B = 256 B per way. Stride 256 B maps every access to set 0.
        let mut cache = tiny_cache(2, 4, ReplacementPolicy::Lru);
        // Touch 3 lines in set 0 repeatedly; 2-way cache thrashes 100%.
        for _ in 0..5 {
            for k in 0..3u64 {
                let out = cache.access_line(k * 256, false);
                assert!(!out.hit, "3-line rotation on 2 ways must miss every access");
            }
        }
        assert_eq!(cache.stats().hits, 0);
        assert_eq!(cache.stats().misses, 15);
        assert_eq!(cache.stats().evictions, 13);
    }

    #[test]
    fn dirty_eviction_reports_exact_evicted_line_address() {
        // 1 set, 2 ways, 64 B lines.
        let mut cache = tiny_cache(2, 1, ReplacementPolicy::Lru);
        assert_eq!(cache.access_line(0x000, true).evicted_dirty_line_addr, None);
        assert_eq!(cache.access_line(0x040, false).evicted_dirty_line_addr, None);
        // Line 0x000 is LRU and dirty; loading 0x080 must evict line_addr 0.
        let out = cache.access_line(0x080, false);
        assert!(!out.hit);
        assert_eq!(out.evicted_dirty_line_addr, Some(0));
        assert_eq!(cache.stats().dirty_writebacks, 1);
    }

    #[test]
    fn tree_plru_diverges_from_lru_on_crafted_four_way_sequence() {
        // Classic 4-way Tree-PLRU divergence:
        // Fill A, B, C, D (ways 0,1,2,3). Touch A, then B (ways 0,1).
        // True LRU victim is C (way 2), whereas Tree-PLRU root points right (2,3)
        // and right-child was pointed away from D -> 0 (way 2). Wait:
        // Touch A (0): root->R(1), L->1. Touch B (1): root->R(1), L->0.
        // Next miss replaces C (2) and sets root->L(0), R->1.
        // Now touch A (0): root->R(1), L->1. Next miss in Tree-PLRU hits R->1 => evicts D (3),
        // even though B (1) is older than D? Wait: let's check exact sequence:
        // Access A,B,C,D -> all 4 resident. Touch A, then A? No:
        // On Tree-PLRU: fill 0,1,2,3 -> state: root=0(L), L=0, R=0? Let's verify:
        // 0: root=1(R), L=1
        // 1: root=1(R), L=0
        // 2: root=0(L), R=1
        // 3: root=0(L), R=0
        // Access 0 (A): root=1(R), L=1
        // Access 1 (B): root=1(R), L=0
        // Access 4 (E): Tree-PLRU picks root->R(1), R=0 => way 2 (C). State becomes root=0(L), R=1.
        // Access 5 (F): Tree-PLRU picks root->L(0), L=0 => way 0 (A, just touched 2 steps ago!),
        // whereas LRU evicts way 3 (D, untouched for 3 steps)!
        let mut lru = tiny_cache(4, 1, ReplacementPolicy::Lru);
        let mut plru = tiny_cache(4, 1, ReplacementPolicy::TreePlru);

        for c in [&mut lru, &mut plru] {
            for line in 0..4u64 {
                c.access_line(line * 64, false);
            }
            c.access_line(0 * 64, false); // A
            c.access_line(1 * 64, false); // B
            c.access_line(4 * 64, false); // E evicts C in both
            c.access_line(5 * 64, false); // F evicts D in LRU, but evicts A in Tree-PLRU!
        }

        // Read-only residency checks: LRU still holds A (and evicted D),
        // while Tree-PLRU evicted A (just touched 2 steps earlier!) and still holds D.
        assert!(lru.contains_line(0 * 64), "LRU must keep A");
        assert!(!lru.contains_line(3 * 64), "LRU must have evicted D");
        assert!(!plru.contains_line(0 * 64), "Tree-PLRU must have evicted A");
        assert!(plru.contains_line(3 * 64), "Tree-PLRU must keep D");
    }
}
