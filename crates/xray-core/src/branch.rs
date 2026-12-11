use alloc::vec;
use alloc::vec::Vec;

use crate::RefusalReason;

/// Branch predictor configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchPredictorKind {
    AlwaysTaken,
    Bimodal2Bit { entries: usize },
    GShare { entries: usize, history_bits: u8 },
}

/// Branch prediction accuracy counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BranchStats {
    pub branches: u64,
    pub hits: u64,
    pub mispredicts: u64,
}

impl BranchStats {
    #[must_use]
    pub fn miss_rate(&self) -> f64 {
        if self.branches == 0 {
            0.0
        } else {
            self.mispredicts as f64 / self.branches as f64
        }
    }
}

/// Per-core deterministic branch predictor.
#[derive(Debug, Clone)]
pub struct BranchPredictor {
    kind: BranchPredictorKind,
    /// 2-bit saturating counters in `0..=3` (0/1 = NotTaken, 2/3 = Taken). Initialized to 2 (Weakly Taken).
    bht: Vec<u8>,
    ghr: u64,
    history_mask: u64,
    stats: BranchStats,
}

impl BranchPredictor {
    pub fn new(kind: BranchPredictorKind) -> Result<Self, RefusalReason> {
        let (table_len, history_mask) = match kind {
            BranchPredictorKind::AlwaysTaken => (0, 0),
            BranchPredictorKind::Bimodal2Bit { entries } => {
                if entries == 0 || !entries.is_power_of_two() {
                    return Err(RefusalReason::InvalidProfile);
                }
                (entries, 0)
            }
            BranchPredictorKind::GShare {
                entries,
                history_bits,
            } => {
                if entries == 0
                    || !entries.is_power_of_two()
                    || history_bits == 0
                    || history_bits > 32
                {
                    return Err(RefusalReason::InvalidProfile);
                }
                let mask = if history_bits == 64 {
                    u64::MAX
                } else {
                    (1u64 << history_bits) - 1
                };
                (entries, mask)
            }
        };

        Ok(Self {
            kind,
            bht: vec![2u8; table_len],
            ghr: 0,
            history_mask,
            stats: BranchStats::default(),
        })
    }

    #[must_use]
    pub const fn stats(&self) -> BranchStats {
        self.stats
    }

    /// Predicts the branch at `pc`, compares against `taken`, updates state, and returns `true` on mispredict.
    pub fn observe(&mut self, pc: u64, taken: bool) -> bool {
        self.stats.branches += 1;

        let predicted = match self.kind {
            BranchPredictorKind::AlwaysTaken => true,
            BranchPredictorKind::Bimodal2Bit { entries } => {
                let idx = ((pc >> 2) as usize) & (entries - 1);
                let pred = self.bht[idx] >= 2;
                update_counter(&mut self.bht[idx], taken);
                pred
            }
            BranchPredictorKind::GShare { entries, .. } => {
                let pc_idx = (pc >> 2) as usize;
                let idx = (pc_idx ^ (self.ghr as usize)) & (entries - 1);
                let pred = self.bht[idx] >= 2;
                update_counter(&mut self.bht[idx], taken);
                self.ghr = ((self.ghr << 1) | u64::from(taken)) & self.history_mask;
                pred
            }
        };

        if predicted == taken {
            self.stats.hits += 1;
            false
        } else {
            self.stats.mispredicts += 1;
            true
        }
    }
}

fn update_counter(counter: &mut u8, taken: bool) {
    if taken {
        *counter = (*counter + 1).min(3);
    } else {
        *counter = counter.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bimodal_learns_tight_loop_with_single_exit_miss() {
        let mut bp = BranchPredictor::new(BranchPredictorKind::Bimodal2Bit { entries: 1024 }).unwrap();
        // 99 taken iterations + 1 exit.
        for i in 0..100 {
            bp.observe(0x4000, i < 99);
        }
        assert_eq!(bp.stats().branches, 100);
        // Weakly Taken init gets first 99 taken right, misses only on the final exit branch.
        assert_eq!(bp.stats().mispredicts, 1);
    }

    #[test]
    fn gshare_learns_alternating_branch_that_defeats_bimodal() {
        let mut bimodal =
            BranchPredictor::new(BranchPredictorKind::Bimodal2Bit { entries: 256 }).unwrap();
        let mut gshare = BranchPredictor::new(BranchPredictorKind::GShare {
            entries: 256,
            history_bits: 4,
        })
        .unwrap();

        // Alternating T, N, T, N at a single PC: bimodal oscillates and misses ~50% after warmup,
        // while gshare correlates on GHR history and reaches 0% misses after warmup.
        for i in 0..200 {
            let taken = i % 2 == 0;
            let bm_miss = bimodal.observe(0x5000, taken);
            let gs_miss = gshare.observe(0x5000, taken);
            if i >= 20 {
                assert!(!gs_miss, "gshare must predict alternating pattern after warmup at step {i}");
                if i % 2 == 1 {
                    // Bimodal stays pinned at WT(2)/ST(3) -> always predicts Taken on N.
                    assert!(bm_miss);
                }
            }
        }
        assert!(bimodal.stats().miss_rate() > 0.45);
        assert!(gshare.stats().miss_rate() < 0.05);
    }

    #[test]
    fn pseudorandom_branch_stream_collapses_predictors_near_fifty_percent() {
        let mut gshare = BranchPredictor::new(BranchPredictorKind::GShare {
            entries: 1024,
            history_bits: 10,
        })
        .unwrap();
        let mut state = 0x1234_5678_9abc_def0u64;
        for _ in 0..2000 {
            // Deterministic xorshift64*.
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            let bit = ((state.wrapping_mul(0x2545_f491_4f6c_dd1d)) >> 63) == 1;
            gshare.observe(0x6000, bit);
        }
        let mr = gshare.stats().miss_rate();
        assert!((0.45..=0.55).contains(&mr), "expected ~50% collapse, got {mr:.4}");
    }
}
