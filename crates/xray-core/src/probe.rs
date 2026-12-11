use alloc::vec::Vec;

use crate::branch::BranchPredictorKind;
use crate::cache::ReplacementPolicy;
use crate::pipeline::{SimConfig, SimInspection, simulate_system_with_inspection};
use crate::prefetch::PrefetchMode;
use crate::{EventKind, HardwareProfile, RefusalReason, TraceEvent};

/// Runs a deterministic 3-pass working-set/stride/policy/prefetch/MLP probe through `simulate_system_with_inspection`.
pub fn run_synthetic_probe(
    profile: &HardwareProfile,
    ws_kb: usize,
    stride: usize,
    policy: ReplacementPolicy,
    prefetch: PrefetchMode,
    dependent: bool,
    max_frames: usize,
) -> Result<SimInspection, RefusalReason> {
    let bytes = ws_kb.clamp(4, 8192) * 1024;
    let step = stride.clamp(8, 4096);
    let mut events = Vec::new();

    for _pass in 0..3 {
        for off in (0..bytes).step_by(step) {
            let addr = 0x1000_0000u64 + off as u64;
            let kind = if dependent {
                EventKind::DependentLoad { addr, size: 8 }
            } else {
                EventKind::Load { addr, size: 8 }
            };
            events.push(TraceEvent {
                core_id: 0,
                pc: 0x1000,
                kind,
            });
            events.push(TraceEvent {
                core_id: 0,
                pc: 0x1004,
                kind: EventKind::Compute { cycles: 1 },
            });
        }
    }

    let cfg = SimConfig {
        num_cores: 1,
        replacement: policy,
        prefetch,
        branch_predictor: BranchPredictorKind::GShare {
            entries: 1024,
            history_bits: 10,
        },
    };
    simulate_system_with_inspection(profile, &cfg, &events, max_frames)
}
