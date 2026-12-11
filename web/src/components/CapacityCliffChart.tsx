"use client";

import { useState } from "react";
import { runWasmProbe } from "../lib/wasmProbe";
import type { CapacityPoint, SimInspectionJson } from "../types";

interface Props {
  activeProfile: string;
  sweep: CapacityPoint[];
}

export function CapacityCliffChart({ activeProfile, sweep }: Props) {
  const [wsKb, setWsKb] = useState(64);
  const [stride, setStride] = useState(64);
  const [policy, setPolicy] = useState("tree_plru");
  const [prefetch, setPrefetch] = useState("next_line_and_stride");
  const [dependent, setDependent] = useState(false);
  const [liveResult, setLiveResult] = useState<SimInspectionJson | null>(null);
  const [probeSource, setProbeSource] = useState<"idle" | "wasm" | "server" | "fallback">("idle");
  const [busy, setBusy] = useState(false);

  const points = sweep.filter((p) => p.profile === activeProfile);
  const matchedPoint = points.find((p) => p.ws_kb === wsKb) ?? points[0];
  const width = 560;
  const height = 160;
  const padL = 42;
  const padB = 24;
  const plotW = width - padL - 16;
  const plotH = height - padB - 14;

  const toX = (idx: number) =>
    padL + (points.length <= 1 ? 0 : (idx / (points.length - 1)) * plotW);
  const toY = (pct: number) => 12 + plotH - (Math.min(100, Math.max(0, pct)) / 100) * plotH;

  const l1Path = points
    .map((p, i) => `${i === 0 ? "M" : "L"}${toX(i).toFixed(1)},${toY(p.l1_miss_pct).toFixed(1)}`)
    .join(" ");
  const l2Path = points
    .map((p, i) => `${i === 0 ? "M" : "L"}${toX(i).toFixed(1)},${toY(p.l2_miss_pct).toFixed(1)}`)
    .join(" ");

  async function runLiveProbe() {
    setBusy(true);
    try {
      const data = await runWasmProbe({
        profile: activeProfile,
        wsKb,
        stride,
        policy,
        prefetch,
        dependent,
      });
      setLiveResult(data);
      setProbeSource("wasm");
      return;
    } catch {
      // Fall back to /api/probe when running under xray serve without wasm, or pre-computed point.
    }
    try {
      const qs = new URLSearchParams({
        profile: activeProfile,
        ws_kb: String(wsKb),
        stride: String(stride),
        policy,
        prefetch,
        dependent: dependent ? "1" : "0",
      });
      const resp = await fetch(`/api/probe?${qs.toString()}`);
      if (!resp.ok) {
        setProbeSource("fallback");
        return;
      }
      const data = (await resp.json()) as SimInspectionJson;
      setLiveResult(data);
      setProbeSource("server");
    } catch {
      setProbeSource("fallback");
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="panel">
      <div className="panel-header">
        <h2 className="panel-title">Capacity Cliff &amp; Live Probe ({activeProfile})</h2>
        <div className="legend">
          <span className="legend-item">
            <span className="swatch" style={{ background: "var(--x-hit)" }} /> L1d Miss / Load %
          </span>
          <span className="legend-item">
            <span className="swatch" style={{ background: "var(--x-miss)" }} /> DRAM Miss / Load %
          </span>
        </div>
      </div>

      <svg className="svg-scope" viewBox={`0 0 ${width} ${height}`} role="img" aria-label="Working set capacity cliff">
        {[0, 50, 100].map((pct) => (
          <g key={pct}>
            <line
              x1={padL}
              y1={toY(pct)}
              x2={width - 16}
              y2={toY(pct)}
              stroke="var(--x-border)"
              strokeDasharray="3 3"
            />
            <text x={4} y={toY(pct) + 4} fill="var(--x-muted)" fontSize={10}>
              {pct}%
            </text>
          </g>
        ))}

        {l1Path && (
          <path
            d={l1Path}
            fill="none"
            stroke="var(--x-hit)"
            strokeWidth={2}
            style={{ filter: "drop-shadow(0 0 4px rgba(61, 220, 132, 0.45))" }}
          />
        )}
        {l2Path && (
          <path
            d={l2Path}
            fill="none"
            stroke="var(--x-miss)"
            strokeWidth={2}
            style={{ filter: "drop-shadow(0 0 4px rgba(255, 92, 92, 0.45))" }}
          />
        )}

        {points.map((p, idx) => (
          <g key={p.ws_kb}>
            <circle cx={toX(idx)} cy={toY(p.l1_miss_pct)} r={3} fill="var(--x-hit)" />
            <circle cx={toX(idx)} cy={toY(p.l2_miss_pct)} r={3} fill="var(--x-miss)" />
            <text x={toX(idx)} y={height - 6} textAnchor="middle" fill="var(--x-muted)" fontSize={10}>
              {p.ws_kb >= 1024 ? `${p.ws_kb / 1024}M` : `${p.ws_kb}K`}
            </text>
          </g>
        ))}
      </svg>

      <div className="probe-controls" style={{ marginTop: 10 }}>
        <label className="field">
          Working Set (KiB)
          <select value={wsKb} onChange={(e) => setWsKb(Number(e.target.value))}>
            {[16, 32, 64, 128, 256, 512, 1024, 2048, 4096].map((v) => (
              <option key={v} value={v}>
                {v} KiB
              </option>
            ))}
          </select>
        </label>
        <label className="field">
          Stride (Bytes)
          <select value={stride} onChange={(e) => setStride(Number(e.target.value))}>
            {[16, 64, 128, 256, 1024, 4096].map((v) => (
              <option key={v} value={v}>
                {v} B
              </option>
            ))}
          </select>
        </label>
        <label className="field">
          Policy
          <select value={policy} onChange={(e) => setPolicy(e.target.value)}>
            <option value="tree_plru">Tree-PLRU</option>
            <option value="lru">True LRU</option>
          </select>
        </label>
        <label className="field">
          Prefetcher
          <select value={prefetch} onChange={(e) => setPrefetch(e.target.value)}>
            <option value="next_line_and_stride">NextLine + Stride</option>
            <option value="next_line">NextLine</option>
            <option value="stride">Stride</option>
            <option value="disabled">Disabled</option>
          </select>
        </label>
        <label className="field">
          Dependency
          <select
            value={dependent ? "1" : "0"}
            onChange={(e) => setDependent(e.target.value === "1")}
          >
            <option value="0">Independent (MSHR MLP)</option>
            <option value="1">DependentLoad (MLP=1)</option>
          </select>
        </label>
        <div className="field" style={{ justifyContent: "flex-end" }}>
          <button
            type="button"
            className="active"
            disabled={busy}
            onClick={() => {
              void runLiveProbe().finally(() => setBusy(false));
            }}
          >
            {busy ? "Running xray-core…" : "Run xray-core (WASM)"}
          </button>
        </div>
      </div>

      {(probeSource === "wasm" || probeSource === "server") && liveResult && (
        <div className="metric-box">
          <span className="tag tag-hit">
            {probeSource === "wasm" ? "WASM XRAY-CORE" : "LIVE XRAY-CORE"}
          </span>{" "}
          cycles=<strong>{liveResult.total_cycles.toLocaleString()}</strong> | ipc={liveResult.ipc.toFixed(2)} |
          L1 miss={(liveResult.l1.miss_rate * 100).toFixed(1)}% | L2 miss={(liveResult.l2.miss_rate * 100).toFixed(1)}% |
          DRAM reads={liveResult.dram_reads.toLocaleString()} | pf hits={liveResult.prefetch.useful_hits}
        </div>
      )}
      {probeSource === "fallback" && matchedPoint && (
        <div className="metric-box">
          <span className="tag tag-warn">SWEEP FALLBACK</span>{" "}
          ws={matchedPoint.ws_kb} KiB | L1 miss={matchedPoint.l1_miss_pct.toFixed(1)}% |
          DRAM miss={matchedPoint.l2_miss_pct.toFixed(1)}% | dram_reads={matchedPoint.dram_reads.toLocaleString()} |
          cycles={matchedPoint.cycles.toLocaleString()}.
        </div>
      )}
    </div>
  );
}
