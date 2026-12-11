use std::cell::RefCell;
use std::fmt::Write as _;

use xray_core::HardwareProfile;
use xray_core::cache::ReplacementPolicy;
use xray_core::prefetch::PrefetchMode;
use xray_core::probe::run_synthetic_probe;

thread_local! {
    static RESULT_BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Runs a deterministic probe in `xray-core` and writes compact JSON into a reusable buffer.
///
/// Returns a pointer to the UTF-8 JSON bytes; call `xray_result_len()` to read its byte length.
#[unsafe(no_mangle)]
pub extern "C" fn xray_probe(
    profile_id: u32,
    ws_kb: u32,
    stride: u32,
    policy_id: u32,
    prefetch_id: u32,
    dependent: u32,
) -> *const u8 {
    let profile = match profile_id {
        1 => HardwareProfile::X86_SERVER_APPROX,
        _ => HardwareProfile::M2_APPROX,
    };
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
        Ok(insp) => {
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
                    "\"l1_sets\":[],\"frames\":[]",
                    "}}"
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
            s
        }
        Err(err) => format!("{{\"error\":\"{err:?}\"}}"),
    };

    RESULT_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        buf.clear();
        buf.extend_from_slice(json.as_bytes());
        buf.as_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn xray_result_len() -> usize {
    RESULT_BUF.with(|cell| cell.borrow().len())
}
