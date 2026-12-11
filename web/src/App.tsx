"use client";

import { useEffect, useState } from "react";
import initialBundle from "./data/xray-bundle.json";
import { CacheHeatmap } from "./components/CacheHeatmap";
import { CapacityCliffChart } from "./components/CapacityCliffChart";
import { StallWaterfall } from "./components/StallWaterfall";
import type { XrayBundle } from "./types";
import "./xray.css";

export interface AppProps {
  chrome?: boolean;
  staticOnly?: boolean;
}

export function App({ chrome = true, staticOnly = false }: AppProps = {}) {
  const [bundle] = useState<XrayBundle>(initialBundle as XrayBundle);
  const [kernelId, setKernelId] = useState<string>(bundle.kernels[0]?.id ?? "aos_vs_soa");
  const [profileName, setProfileName] = useState<"m2_approx" | "x86_server_approx">("m2_approx");

  useEffect(() => {
    const k = new URLSearchParams(window.location.search).get("kernel");
    if (k && bundle.kernels.some((item) => item.id === k)) {
      setKernelId(k);
    }
  }, [bundle.kernels]);

  const selectKernel = (id: string) => {
    setKernelId(id);
    if (typeof window !== "undefined") {
      const url = new URL(window.location.href);
      url.searchParams.set("kernel", id);
      window.history.replaceState(null, "", url);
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
              onClick={() => setProfileName(p)}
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
              className={k.id === kernel.id ? "active" : ""}
              aria-current={k.id === kernel.id ? "true" : undefined}
              onClick={() => selectKernel(k.id)}
            >
              {k.id}
            </button>
          ))}
        </div>
        <p style={{ margin: "10px 0 0", color: "var(--x-text)" }}>
          <strong>{kernel.title}:</strong> {kernel.claim}
        </p>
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
          labelA={kernel.label_a}
          labelB={kernel.label_b}
          a={simPair.a.breakdown}
          b={simPair.b.breakdown}
          totalA={simPair.a.total_cycles}
          totalB={simPair.b.total_cycles}
        />

        <CacheHeatmap
          title={`L1d Set/Way Residency & Trace Scrubber (${kernel.num_cores} core)`}
          setsA={simPair.a.l1_sets}
          setsB={simPair.b.l1_sets}
          framesA={kernel.sim_m2.a.frames}
          framesB={kernel.sim_m2.b.frames}
        />
      </div>

      <CapacityCliffChart
        activeProfile={profileName}
        sweep={bundle.capacity_sweep}
        staticOnly={staticOnly}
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
