"use client";

import { useEffect, useState, type ChangeEvent } from "react";
import initialBundle from "./data/xray-bundle.json";
import { CacheHeatmap } from "./components/CacheHeatmap";
import { CapacityCliffChart } from "./components/CapacityCliffChart";
import { SiliconSweepPanel } from "./components/SiliconSweepPanel";
import { StallWaterfall } from "./components/StallWaterfall";
import { runWasmTraceFile } from "./lib/wasmProbe";
import type { SimInspectionJson, XrayBundle } from "./types";
import "./xray.css";

export interface AppProps {
  chrome?: boolean;
}

function buildDemoFalseSharingTrace(): Uint8Array {
  // 2 cores storing alternately to different 4B words in the same 64B cache line.
  const count = 32;
  const buf = new Uint8Array(16 + count * 24);
  const dv = new DataView(buf.buffer);
  const magic = "XRAYTR01";
  for (let i = 0; i < magic.length; i++) {
    buf[i] = magic.charCodeAt(i);
  }
  dv.setUint32(8, 1, true); // version = 1
  for (let i = 0; i < count; i++) {
    const off = 16 + i * 24;
    const core = i & 1;
    buf[off] = core;
    buf[off + 1] = 2; // Store
    buf[off + 2] = 4; // 4 bytes
    dv.setUint32(off + 8, 0x2000 + core * 4, true);
    dv.setUint32(off + 16, 0x80000 + core * 8, true);
  }
  return buf;
}

export function App({ chrome = true }: AppProps = {}) {
  const [bundle] = useState<XrayBundle>(initialBundle as XrayBundle);
  const [kernelId, setKernelId] = useState<string>(bundle.kernels[0]?.id ?? "aos_vs_soa");
  const [profileName, setProfileName] = useState<"m2_approx" | "x86_server_approx">("m2_approx");
  const [uploadedTrace, setUploadedTrace] = useState<{
    name: string;
    bytes: Uint8Array;
    sim: SimInspectionJson;
  } | null>(null);
  const [uploadError, setUploadError] = useState<string | null>(null);

  useEffect(() => {
    const k = new URLSearchParams(window.location.search).get("kernel");
    if (k && bundle.kernels.some((item) => item.id === k)) {
      setKernelId(k);
    }
  }, [bundle.kernels]);

  const selectKernel = (id: string) => {
    setUploadedTrace(null);
    setUploadError(null);
    setKernelId(id);
    if (typeof window !== "undefined") {
      const url = new URL(window.location.href);
      url.searchParams.set("kernel", id);
      window.history.replaceState(null, "", url);
    }
  };

  const switchProfile = async (p: "m2_approx" | "x86_server_approx") => {
    setProfileName(p);
    if (uploadedTrace) {
      try {
        const sim = await runWasmTraceFile(uploadedTrace.bytes, p);
        setUploadedTrace({ ...uploadedTrace, sim });
      } catch (err) {
        setUploadError(err instanceof Error ? err.message : String(err));
      }
    }
  };

  const handleTraceUpload = async (e: ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = "";
    if (!file) return;
    setUploadError(null);
    try {
      const bytes = new Uint8Array(await file.arrayBuffer());
      const sim = await runWasmTraceFile(bytes, profileName);
      setUploadedTrace({ name: file.name, bytes, sim });
    } catch (err) {
      setUploadedTrace(null);
      setUploadError(err instanceof Error ? err.message : String(err));
    }
  };

  const runDemoTrace = async () => {
    setUploadError(null);
    try {
      const bytes = buildDemoFalseSharingTrace();
      const sim = await runWasmTraceFile(bytes, profileName);
      setUploadedTrace({ name: "demo-false-sharing.bin", bytes, sim });
    } catch (err) {
      setUploadedTrace(null);
      setUploadError(err instanceof Error ? err.message : String(err));
    }
  };

  const kernel = bundle.kernels.find((k) => k.id === kernelId) ?? bundle.kernels[0];
  const simPair = profileName === "m2_approx" ? kernel.sim_m2 : kernel.sim_x86;
  const activeProfile = bundle.profiles.find((p) => p.name === profileName) ?? bundle.profiles[0];

  const isSignificant = kernel.silicon.verdict === "SIGNIFICANT";
  const errPct = kernel.silicon.sim_error_pct;
  const Root = chrome ? "main" : "div";

  return (
    <Root className={`xray-instrument ${chrome ? "xray-standalone" : ""}`}>
      <div className="panel topbar">
        <div>
          {chrome ? (
            <h1 className="brand-title">CPU-XRAY // MICROARCHITECTURE INSTRUMENT</h1>
          ) : (
            <p className="brand-title" aria-hidden="true">
              CPU-XRAY // MICROARCHITECTURE INSTRUMENT
            </p>
          )}
          <p className="brand-sub">
            Host: {bundle.host.os}/{bundle.host.arch} | {bundle.host.trials} trials/variant | Profile:{" "}
            {activeProfile.name} ({activeProfile.l1d_kb}K L1d / {activeProfile.l2_kb}K L2 /{" "}
            {activeProfile.dram_lat}c DRAM)
          </p>
        </div>
        <div className="btn-row" role="group" aria-label="Target hardware profile">
          {(["m2_approx", "x86_server_approx"] as const).map((p) => (
            <button
              key={p}
              type="button"
              className={profileName === p ? "active" : ""}
              aria-pressed={profileName === p}
              onClick={() => void switchProfile(p)}
            >
              {p}
            </button>
          ))}
        </div>
      </div>

      <nav className="panel" aria-label="Benchmark Kernels">
        <div className="btn-row">
          {bundle.kernels.map((k) => (
            <button
              key={k.id}
              type="button"
              className={!uploadedTrace && k.id === kernel.id ? "active" : ""}
              aria-current={!uploadedTrace && k.id === kernel.id ? "true" : undefined}
              onClick={() => selectKernel(k.id)}
            >
              {k.id}
            </button>
          ))}
          <label className="upload-btn">
            <span>Load XRAYTR01 .bin</span>
            <input
              type="file"
              accept=".bin"
              className="sr-only"
              onChange={(e) => void handleTraceUpload(e)}
            />
          </label>
          <button type="button" onClick={() => void runDemoTrace()}>
            Demo .bin (WASM)
          </button>
          {uploadedTrace && (
            <button
              type="button"
              onClick={() => {
                setUploadedTrace(null);
                setUploadError(null);
              }}
            >
              Clear Trace
            </button>
          )}
        </div>
        {uploadError && (
          <p style={{ margin: "10px 0 0", color: "var(--x-miss)" }}>
            <span className="tag tag-miss">REFUSED</span> Invalid trace file: {uploadError}
          </p>
        )}
        {uploadedTrace ? (
          <p style={{ margin: "10px 0 0", color: "var(--x-info)" }}>
            <strong>Uploaded Trace ({uploadedTrace.name}):</strong>{" "}
            {uploadedTrace.sim.ops_executed.toLocaleString()} ops |{" "}
            {uploadedTrace.sim.total_cycles.toLocaleString()} cycles | IPC{" "}
            {uploadedTrace.sim.ipc.toFixed(2)} | L1 miss{" "}
            {(uploadedTrace.sim.l1.miss_rate * 100).toFixed(1)}% | FS{" "}
            {uploadedTrace.sim.false_sharing_events} | BrMiss{" "}
            {(uploadedTrace.sim.branches.miss_rate * 100).toFixed(1)}%
          </p>
        ) : (
          <p style={{ margin: "10px 0 0", color: "var(--x-text)" }}>
            <strong>{kernel.title}:</strong> {kernel.claim}
          </p>
        )}
      </nav>

      <section className="panel" aria-labelledby="xray-truth-heading">
        <div className="panel-header">
          <h2 id="xray-truth-heading" className="panel-title">
            Sim vs. Silicon Truth &amp; Refusal Gates
          </h2>
          <div className="btn-row" style={{ alignItems: "center" }}>
            <span className={`tag ${kernel.audit.status === "Clean" ? "tag-hit" : "tag-miss"}`}>
              ASM AUDIT: {kernel.audit.status}
            </span>
            {kernel.audit.simd_suppressed_by_trace && (
              <span className="tag tag-warn">TRACE SUPPRESSED SIMD</span>
            )}
            <span className={`tag ${kernel.checksum_match ? "tag-hit" : "tag-info"}`}>
              {kernel.checksum_match
                ? `CHECKSUM MATCH (${kernel.checksum_a})`
                : `DISTINCT WORKLOADS (${kernel.checksum_a} / ${kernel.checksum_b})`}
            </span>
            <span className={`tag ${isSignificant ? "tag-hit" : "tag-miss"}`}>
              {isSignificant ? `SILICON SIGNIFICANT (t=${kernel.silicon.t_stat})` : `REFUSED: ${kernel.silicon.verdict}`}
            </span>
          </div>
        </div>

        <div className="truth-grid">
          <div className="metric-box">
            <div className="metric-label">Sim Speedup ({profileName})</div>
            <div className="metric-val" style={{ color: "var(--x-hit)" }}>
              {simPair.speedup.toFixed(2)}x
            </div>
            <div className="metric-sub">
              A={simPair.a.total_cycles.toLocaleString()}c | B={simPair.b.total_cycles.toLocaleString()}c
            </div>
          </div>

          <div className="metric-box">
            <div className="metric-label">M2 Silicon Speedup</div>
            <div className="metric-val" style={{ color: "var(--x-info)" }}>
              {kernel.silicon.speedup.toFixed(2)}x
            </div>
            <div className="metric-sub">
              A={kernel.silicon.med_a_ms.toFixed(2)}ms (CV {kernel.silicon.cv_a_pct.toFixed(1)}%) | B=
              {kernel.silicon.med_b_ms.toFixed(2)}ms (CV {kernel.silicon.cv_b_pct.toFixed(1)}%)
            </div>
          </div>

          <div className="metric-box">
            <div className="metric-label">Sim Prediction Error vs M2</div>
            <div
              className="metric-val"
              style={{
                color:
                  errPct === null
                    ? "var(--x-miss)"
                    : Math.abs(errPct) <= 35
                      ? "var(--x-hit)"
                      : "var(--x-warn)",
              }}
            >
              {errPct === null ? "WITHHELD" : `${errPct >= 0 ? "+" : ""}${errPct.toFixed(1)}%`}
            </div>
            <div className="metric-sub">
              {profileName === "x86_server_approx"
                ? "Comparing M2 silicon against M2 profile error"
                : "Fixed hardware profile, zero per-kernel tuning"}
            </div>
          </div>

          <div className="metric-box">
            <div className="metric-label">Coherence / Branch / Prefetch</div>
            <div className="metric-val" style={{ fontSize: 14 }}>
              FS={simPair.a.false_sharing_events} | BrMiss={(simPair.a.branches.miss_rate * 100).toFixed(1)}%
            </div>
            <div className="metric-sub">
              PF useful A={simPair.a.prefetch.useful_hits} / B={simPair.b.prefetch.useful_hits} | L1 miss A=
              {(simPair.a.l1.miss_rate * 100).toFixed(1)}%
            </div>
          </div>
        </div>
      </section>

      <div className="two-col">
        <StallWaterfall
          labelA={uploadedTrace ? uploadedTrace.name : kernel.label_a}
          labelB={uploadedTrace ? "(baseline off)" : kernel.label_b}
          a={uploadedTrace ? uploadedTrace.sim.breakdown : simPair.a.breakdown}
          b={
            uploadedTrace
              ? { compute: 0, l1: 0, l2: 0, dram: 0, coherence: 0, branch: 0 }
              : simPair.b.breakdown
          }
          totalA={uploadedTrace ? uploadedTrace.sim.total_cycles : simPair.a.total_cycles}
          totalB={uploadedTrace ? 0 : simPair.b.total_cycles}
        />

        <CacheHeatmap
          title={`L1d Set/Way Residency & Trace Scrubber (${uploadedTrace ? "WASM trace" : `${kernel.num_cores} core`})`}
          setsA={uploadedTrace ? uploadedTrace.sim.l1_sets : simPair.a.l1_sets}
          setsB={uploadedTrace ? [] : simPair.b.l1_sets}
          framesA={uploadedTrace ? uploadedTrace.sim.frames : kernel.sim_m2.a.frames}
          framesB={uploadedTrace ? [] : kernel.sim_m2.b.frames}
        />
      </div>

      <CapacityCliffChart
        activeProfile={profileName}
        sweep={bundle.capacity_sweep}
      />

      <SiliconSweepPanel
        activeKernelId={kernel.id}
        sweeps={bundle.silicon_sweeps ?? []}
      />

      <section className="panel" aria-labelledby="xray-asm-heading">
        <div className="panel-header">
          <h2 id="xray-asm-heading" className="panel-title">
            Emitted clang -O2 Assembly (Pure Uninstrumented Build)
          </h2>
          <div className="legend">
            <span>
              A: {kernel.audit.pure_a.insns} insns, {kernel.audit.pure_a.mem} mem,{" "}
              {kernel.audit.pure_a.simd} simd, {kernel.audit.pure_a.branches} br,{" "}
              {kernel.audit.pure_a.csel} csel
            </span>
            <span>
              B: {kernel.audit.pure_b.insns} insns, {kernel.audit.pure_b.mem} mem,{" "}
              {kernel.audit.pure_b.simd} simd, {kernel.audit.pure_b.branches} br,{" "}
              {kernel.audit.pure_b.csel} csel
            </span>
          </div>
        </div>
        <div className="asm-grid">
          <div>
            <div className="metric-label" style={{ marginBottom: 4 }}>
              kernel_variant_a ({kernel.label_a})
            </div>
            <pre className="asm-box" tabIndex={0} aria-label="Emitted assembly for kernel variant A">{kernel.asm_a}</pre>
          </div>
          <div>
            <div className="metric-label" style={{ marginBottom: 4 }}>
              kernel_variant_b ({kernel.label_b})
            </div>
            <pre className="asm-box" tabIndex={0} aria-label="Emitted assembly for kernel variant B">{kernel.asm_b}</pre>
          </div>
        </div>
      </section>
    </Root>
  );
}
