use alloc::vec;
use alloc::vec::Vec;

const PAGE_SHIFT: u32 = 12; // 4 KiB page boundary guard
const STRIDE_TABLE_ENTRIES: usize = 256;
pub const MAX_PREFETCH_TARGETS: usize = 4;

/// Hardware prefetcher policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefetchMode {
    Disabled,
    NextLine,
    Stride,
    NextLineAndStride,
}

/// Prefetch accuracy and pollution counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PrefetchStats {
    pub issued: u64,
    pub redundant_skips: u64,
    pub useful_hits: u64,
    pub unused_evictions: u64,
}

impl PrefetchStats {
    #[must_use]
    pub fn accuracy(&self) -> f64 {
        if self.issued == 0 {
            0.0
        } else {
            self.useful_hits as f64 / self.issued as f64
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct StrideEntry {
    valid: bool,
    tag_pc: u64,
    last_addr: u64,
    last_stride: i64,
    confidence: u8,
}

/// Per-core next-line and PC-indexed stride prefetcher with 4 KiB page-boundary guard.
#[derive(Debug, Clone)]
pub struct HardwarePrefetcher {
    mode: PrefetchMode,
    line_bytes: u64,
    stride_table: Vec<StrideEntry>,
}

impl HardwarePrefetcher {
    #[must_use]
    pub fn new(mode: PrefetchMode, line_bytes: usize) -> Self {
        Self {
            mode,
            line_bytes: line_bytes as u64,
            stride_table: vec![StrideEntry::default(); STRIDE_TABLE_ENTRIES],
        }
    }

    #[must_use]
    pub const fn mode(&self) -> PrefetchMode {
        self.mode
    }

    /// Observes a demand access `(pc, addr, was_l1_miss)` and returns up to 4 line-aligned prefetch targets.
    pub fn on_access(&mut self, pc: u64, addr: u64, was_l1_miss: bool) -> [Option<u64>; MAX_PREFETCH_TARGETS] {
        if matches!(self.mode, PrefetchMode::Disabled) {
            return [None; MAX_PREFETCH_TARGETS];
        }

        let mut out = [None; MAX_PREFETCH_TARGETS];
        let mut idx = 0;

        let line_aligned = (addr / self.line_bytes) * self.line_bytes;
        let same_page = |target: u64| (target >> PAGE_SHIFT) == (addr >> PAGE_SHIFT);

        if matches!(self.mode, PrefetchMode::NextLine | PrefetchMode::NextLineAndStride)
            && was_l1_miss
        {
            let next_line = line_aligned.saturating_add(self.line_bytes);
            if same_page(next_line) {
                out[idx] = Some(next_line);
                idx += 1;
            }
        }

        if matches!(self.mode, PrefetchMode::Stride | PrefetchMode::NextLineAndStride)
            && let Some((stride, conf)) = self.update_stride(pc, addr)
        {
            // Look ahead 1 step for Stride, or up to 4 steps when NextLineAndStride reaches max stream confidence (3).
            let degree = if matches!(self.mode, PrefetchMode::NextLineAndStride) && conf >= 3 {
                MAX_PREFETCH_TARGETS
            } else {
                1
            };
            for step in 1..=degree {
                if idx >= MAX_PREFETCH_TARGETS {
                    break;
                }
                let Some(offset) = stride.checked_mul(step as i64) else {
                    break;
                };
                let Some(target_addr) = addr.checked_add_signed(offset) else {
                    break;
                };
                let target_line = (target_addr / self.line_bytes) * self.line_bytes;
                if target_line != line_aligned
                    && same_page(target_line)
                    && !out[..idx].contains(&Some(target_line))
                {
                    out[idx] = Some(target_line);
                    idx += 1;
                }
            }
        }

        out
    }

    fn update_stride(&mut self, pc: u64, addr: u64) -> Option<(i64, u8)> {
        let slot = ((pc >> 2) as usize) & (STRIDE_TABLE_ENTRIES - 1);
        let entry = &mut self.stride_table[slot];

        if !entry.valid || entry.tag_pc != pc {
            *entry = StrideEntry {
                valid: true,
                tag_pc: pc,
                last_addr: addr,
                last_stride: 0,
                confidence: 0,
            };
            return None;
        }

        let stride = addr as i128 - entry.last_addr as i128;
        let Ok(stride_i64) = i64::try_from(stride) else {
            entry.last_addr = addr;
            entry.confidence = 0;
            return None;
        };

        if stride_i64 != 0 && stride_i64 == entry.last_stride {
            entry.confidence = (entry.confidence + 1).min(3);
        } else {
            entry.last_stride = stride_i64;
            entry.confidence = 0;
        }
        entry.last_addr = addr;

        if entry.confidence >= 2 {
            Some((entry.last_stride, entry.confidence))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_line_prefetcher_stops_at_4k_page_boundary() {
        let mut pf = HardwarePrefetcher::new(PrefetchMode::NextLine, 64);
        assert_eq!(pf.on_access(0x1000, 0x0f80, true), [Some(0x0fc0), None, None, None]);
        // At last line of 4 KiB page (0x0fc0..0x1000), next line crosses into 0x1000 -> suppressed.
        assert_eq!(pf.on_access(0x1000, 0x0fc0, true), [None, None, None, None]);
    }

    #[test]
    fn stride_prefetcher_trains_after_repeated_constant_stride() {
        let mut pf = HardwarePrefetcher::new(PrefetchMode::Stride, 64);
        let pc = 0x4000;
        // Stride = +128 B (2 cache lines). Needs 2 matching stride observations for confidence >= 2.
        assert_eq!(pf.on_access(pc, 0x1_0000, true), [None; 4]); // init
        assert_eq!(pf.on_access(pc, 0x1_0080, true), [None; 4]); // first stride=128, conf=0
        assert_eq!(pf.on_access(pc, 0x1_0100, true), [None; 4]); // second stride=128, conf=1
        assert_eq!(
            pf.on_access(pc, 0x1_0180, true),
            [Some(0x1_0200), None, None, None] // conf=2 -> prefetches 0x1_0200!
        );
    }
}
