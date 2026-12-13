export interface ProfileSummary {
  name: string;
  l1d_kb: number;
  l1d_ways: number;
  l2_kb: number;
  l2_ways: number;
  line_bytes: number;
  l1_lat: number;
  l2_lat: number;
  dram_lat: number;
  mshr_count: number;
  branch_penalty: number;
}

export interface CapacityPoint {
  profile: string;
  ws_kb: number;
  l1_miss_pct: number;
  l2_miss_pct: number;
  dram_reads: number;
  cycles: number;
}

export interface StallBreakdown {
  compute: number;
  l1: number;
  l2: number;
  dram: number;
  coherence: number;
  branch: number;
}

export interface CacheWaySlot {
  way: number;
  valid: boolean;
  dirty: boolean;
  prefetched: boolean;
  mesi: "I" | "S" | "E" | "M";
  tag: string;
}

export interface CacheSetRow {
  set: number;
  ways: CacheWaySlot[];
}

export interface TraceFrame {
  idx: number;
  core: number;
  pc: string;
  op: string;
  addr: string;
  outcome: string;
  set: number | null;
  cycles: number;
  breakdown: StallBreakdown;
}

export interface SimInspectionJson {
  total_cycles: number;
  ops_executed: number;
  ipc: number;
  breakdown: StallBreakdown;
  l1: { accesses: number; hits: number; misses: number; miss_rate: number };
  l2: { accesses: number; hits: number; misses: number; miss_rate: number };
  dram_reads: number;
  dram_writes: number;
  coherence_invalidations: number;
  false_sharing_events: number;
  true_sharing_events: number;
  prefetch: {
    issued: number;
    useful_hits: number;
    unused_evictions: number;
    accuracy: number;
  };
  branches: {
    branches: number;
    hits: number;
    mispredicts: number;
    miss_rate: number;
  };
  l1_sets: CacheSetRow[];
  frames: TraceFrame[];
}

export interface AsmProfile {
  insns: number;
  mem: number;
  simd: number;
  branches: number;
  csel: number;
}

export interface KernelEntry {
  id: string;
  title: string;
  claim: string;
  label_a: string;
  label_b: string;
  trace_size: number;
  bench_size: number;
  bench_iters: number;
  num_cores: number;
  checksum_a: string;
  checksum_b: string;
  checksum_match: boolean;
  audit: {
    pure_a: AsmProfile;
    pure_b: AsmProfile;
    trace_a: AsmProfile;
    trace_b: AsmProfile;
    simd_suppressed_by_trace: boolean;
    status: string;
  };
  asm_a: string;
  asm_b: string;
  sim_m2: { speedup: number; a: SimInspectionJson; b: SimInspectionJson };
  sim_x86: { speedup: number; a: SimInspectionJson; b: SimInspectionJson };
  silicon: {
    med_a_ms: number;
    cv_a_pct: number;
    med_b_ms: number;
    cv_b_pct: number;
    verdict: string;
    speedup: number;
    sim_error_pct: number | null;
    t_stat: number | null;
    delta_pct: number;
  };
}

export interface SiliconSweepPoint {
  kernel_id: string;
  label: string;
  ws_kb: number;
  size: number;
  bench_iters: number;
  med_a_ms: number;
  cv_a_pct: number;
  med_b_ms: number;
  cv_b_pct: number;
  verdict: string;
  speedup: number;
  t_stat: number | null;
  sim_speedup: number | null;
  ns_per_hop_a: number | null;
  ns_per_hop_b: number | null;
}

export interface XrayBundle {
  host: { os: string; arch: string; trials: number };
  profiles: ProfileSummary[];
  capacity_sweep: CapacityPoint[];
  silicon_sweeps?: SiliconSweepPoint[];
  kernels: KernelEntry[];
}
