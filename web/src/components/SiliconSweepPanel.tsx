"use client";

import { useEffect, useState } from "react";
import type { SiliconSweepPoint } from "../types";

interface Props {
  activeKernelId: string;
  sweeps: SiliconSweepPoint[];
}

type SweepMode = "matmul_naive_vs_tiled" | "pointer_chase";

function formatWs(kb: number): string {
  return kb >= 1024 ? `${(kb / 1024).toFixed(kb % 1024 === 0 ? 0 : 1)}M` : `${kb}K`;
}

export function SiliconSweepPanel({ activeKernelId, sweeps }: Props) {
  const [mode, setMode] = useState<SweepMode>(
    activeKernelId === "pointer_chase" ? "pointer_chase" : "matmul_naive_vs_tiled",
  );

  useEffect(() => {
    if (activeKernelId === "pointer_chase" || activeKernelId === "matmul_naive_vs_tiled") {
      setMode(activeKernelId);
    }
  }, [activeKernelId]);

  const points = sweeps.filter((p) => p.kernel_id === mode);
  if (points.length === 0) {
    return null;
  }

  const width = 600;
  const height = 176;
  const padL = 48;
  const padR = 20;
  const padT = 14;
  const padB = 26;
  const plotW = width - padL - padR;
  const plotH = height - padT - padB;

  const toX = (idx: number) =>
    padL + (points.length <= 1 ? 0 : (idx / (points.length - 1)) * plotW);

  const isPointer = mode === "pointer_chase";

  // Matmul plots M2 speedup vs 1.00x breakeven; pointer_chase plots log10(ns/hop) across 1..150 ns.
  const maxSpeedup = Math.max(2.1, ...points.map((p) => p.speedup * 1.1));
  const minSpeedup = 0.5;
  const toYSpeedup = (spd: number) => {
    const clamped = Math.min(maxSpeedup, Math.max(minSpeedup, spd));
    return padT + plotH - ((clamped - minSpeedup) / (maxSpeedup - minSpeedup)) * plotH;
  };

  const logMin = Math.log10(1.0);
  const logMax = Math.log10(150.0);
  const toYNs = (ns: number) => {
    const clamped = Math.min(150.0, Math.max(1.0, ns));
    const norm = (Math.log10(clamped) - logMin) / (logMax - logMin);
    return padT + plotH - norm * plotH;
  };

  const matmulSilPath = !isPointer
    ? points.map((p, i) => `${i === 0 ? "M" : "L"}${toX(i).toFixed(1)},${toYSpeedup(p.speedup).toFixed(1)}`).join(" ")
    : "";
  const matmulSimPts = !isPointer ? points.filter((p) => p.sim_speedup !== null) : [];
  const matmulSimPath = matmulSimPts
    .map((p, i) => {
      const idx = points.indexOf(p);
      return `${i === 0 ? "M" : "L"}${toX(idx).toFixed(1)},${toYSpeedup(p.sim_speedup ?? 1).toFixed(1)}`;
    })
    .join(" ");

  const randNsPath = isPointer
    ? points
        .map((p, i) => `${i === 0 ? "M" : "L"}${toX(i).toFixed(1)},${toYNs(p.ns_per_hop_a ?? 1).toFixed(1)}`)
        .join(" ")
    : "";
  const seqNsPath = isPointer
    ? points
        .map((p, i) => `${i === 0 ? "M" : "L"}${toX(i).toFixed(1)},${toYNs(p.ns_per_hop_b ?? 1).toFixed(1)}`)
        .join(" ")
    : "";

  const l1BoundaryIdx = points.findIndex((p) => p.ws_kb === 128);
  const l2BoundaryIdx = points.findIndex((p) => p.ws_kb === 16384);

  return (
    <section className="panel" aria-labelledby="xray-sweep-heading">
      <div className="panel-header">
        <div>
          <h2 id="xray-sweep-heading" className="panel-title">
            Empirical M2 Crossover Sweeps (Clocked Silicon)
          </h2>
          <p className="brand-sub" style={{ margin: "2px 0 0" }}>
            {isPointer
              ? "pointer_chase fixed at 2,097,152 hops/trial: 128 KiB L1d and 16 MiB L2 capacity cliffs in ns/hop (log scale)."
              : "matmul_naive_vs_tiled (3 x N^2 x 8B): tiling loses inside L1d/small-N, crosses breakeven (1.00x), and peaks near 2x."}
          </p>
        </div>
        <div className="btn-row" role="group" aria-label="Silicon crossover sweep kernel">
          <button
            type="button"
            className={!isPointer ? "active" : ""}
            aria-pressed={!isPointer}
            onClick={() => setMode("matmul_naive_vs_tiled")}
          >
            matmul crossover (96K-24M)
          </button>
          <button
            type="button"
            className={isPointer ? "active" : ""}
            aria-pressed={isPointer}
            onClick={() => setMode("pointer_chase")}
          >
            pointer_chase cliff (64K-64M)
          </button>
        </div>
      </div>

      <div className="legend" style={{ marginBottom: 8 }}>
        {isPointer ? (
          <>
            <span className="legend-item">
              <span className="swatch" style={{ background: "var(--x-miss)" }} /> Sattolo Random (ns/hop)
            </span>
            <span className="legend-item">
              <span className="swatch" style={{ background: "var(--x-hit)" }} /> Sequential Stream (ns/hop)
            </span>
          </>
        ) : (
          <>
            <span className="legend-item">
              <span className="swatch" style={{ background: "var(--x-info)" }} /> M2 Silicon Speedup (Naive / Tiled)
            </span>
            <span className="legend-item">
              <span className="swatch" style={{ background: "var(--x-hit)" }} /> xray-core M2_APPROX (Small-N Trace)
            </span>
            <span className="legend-item">
              <span className="swatch" style={{ background: "var(--x-warn)" }} /> Refused Point (Welch-t CI Crosses 0)
            </span>
          </>
        )}
      </div>

      <svg
        className="svg-scope"
        viewBox={`0 0 ${width} ${height}`}
        role="img"
        aria-label={
          isPointer
            ? "Apple M2 pointer-chase latency per hop across 64 KiB to 64 MiB"
            : "Apple M2 matmul naive vs tiled speedup crossover from N=64 to N=1024"
        }
      >
        {isPointer
          ? [1, 3, 10, 30, 100].map((ns) => (
              <g key={ns}>
                <line
                  x1={padL}
                  y1={toYNs(ns)}
                  x2={width - padR}
                  y2={toYNs(ns)}
                  stroke="var(--x-border)"
                  strokeDasharray="3 3"
                />
                <text x={4} y={toYNs(ns) + 4} fill="var(--x-muted)" fontSize={10}>
                  {ns}ns
                </text>
              </g>
            ))
          : [0.5, 1.0, 1.5, 2.0].map((spd) => (
              <g key={spd}>
                <line
                  x1={padL}
                  y1={toYSpeedup(spd)}
                  x2={width - padR}
                  y2={toYSpeedup(spd)}
                  stroke={spd === 1.0 ? "var(--x-warn)" : "var(--x-border)"}
                  strokeDasharray={spd === 1.0 ? "6 4" : "3 3"}
                />
                <text
                  x={4}
                  y={toYSpeedup(spd) + 4}
                  fill={spd === 1.0 ? "var(--x-warn)" : "var(--x-muted)"}
                  fontSize={10}
                >
                  {spd.toFixed(1)}x
                </text>
              </g>
            ))}

        {isPointer && l1BoundaryIdx >= 0 && (
          <g>
            <line
              x1={toX(l1BoundaryIdx)}
              y1={padT}
              x2={toX(l1BoundaryIdx)}
              y2={padT + plotH}
              stroke="var(--x-info)"
              strokeDasharray="4 4"
            />
            <text x={toX(l1BoundaryIdx) + 4} y={padT + 10} fill="var(--x-info)" fontSize={9}>
              128K L1d
            </text>
          </g>
        )}

        {isPointer && l2BoundaryIdx >= 0 && (
          <g>
            <line
              x1={toX(l2BoundaryIdx)}
              y1={padT}
              x2={toX(l2BoundaryIdx)}
              y2={padT + plotH}
              stroke="var(--x-warn)"
              strokeDasharray="4 4"
            />
            <text x={toX(l2BoundaryIdx) - 42} y={padT + 10} fill="var(--x-warn)" fontSize={9}>
              16M L2
            </text>
          </g>
        )}

        {!isPointer && matmulSimPath && (
          <path d={matmulSimPath} fill="none" stroke="var(--x-hit)" strokeWidth={1.8} strokeDasharray="4 3" />
        )}
        {!isPointer && matmulSilPath && (
          <path
            d={matmulSilPath}
            fill="none"
            stroke="var(--x-info)"
            strokeWidth={2.2}
            style={{ filter: "drop-shadow(0 0 4px rgba(76, 201, 240, 0.45))" }}
          />
        )}
        {isPointer && randNsPath && (
          <path
            d={randNsPath}
            fill="none"
            stroke="var(--x-miss)"
            strokeWidth={2.2}
            style={{ filter: "drop-shadow(0 0 4px rgba(255, 107, 107, 0.45))" }}
          />
        )}
        {isPointer && seqNsPath && (
          <path
            d={seqNsPath}
            fill="none"
            stroke="var(--x-hit)"
            strokeWidth={2}
            style={{ filter: "drop-shadow(0 0 4px rgba(61, 220, 132, 0.45))" }}
          />
        )}

        {points.map((p, idx) => {
          const x = toX(idx);
          const refused = p.verdict !== "SIGNIFICANT";
          if (isPointer) {
            return (
              <g key={`${p.kernel_id}-${p.size}`}>
                <circle
                  cx={x}
                  cy={toYNs(p.ns_per_hop_a ?? 1)}
                  r={refused ? 4 : 3.5}
                  fill={refused ? "#040805" : "var(--x-miss)"}
                  stroke={refused ? "var(--x-warn)" : "var(--x-miss)"}
                  strokeWidth={1.5}
                />
                <circle cx={x} cy={toYNs(p.ns_per_hop_b ?? 1)} r={3} fill="var(--x-hit)" />
                <text x={x} y={height - 7} textAnchor="middle" fill="var(--x-muted)" fontSize={10}>
                  {formatWs(p.ws_kb)}
                </text>
              </g>
            );
          }
          return (
            <g key={`${p.kernel_id}-${p.size}`}>
              {p.sim_speedup !== null && (
                <circle cx={x} cy={toYSpeedup(p.sim_speedup)} r={3} fill="var(--x-hit)" />
              )}
              <circle
                cx={x}
                cy={toYSpeedup(p.speedup)}
                r={refused ? 4.5 : 3.5}
                fill={refused ? "#040805" : "var(--x-info)"}
                stroke={refused ? "var(--x-warn)" : "var(--x-info)"}
                strokeWidth={1.8}
              />
              <text x={x} y={height - 7} textAnchor="middle" fill="var(--x-muted)" fontSize={10}>
                N={p.size}
              </text>
            </g>
          );
        })}
      </svg>

      <div
        className="sweep-table-wrap"
        tabIndex={0}
        role="region"
        aria-label="Silicon crossover sweep measurements"
      >
        <table className="sweep-table">
          <thead>
            <tr>
              <th>Point</th>
              <th>Working Set</th>
              <th>Median A / B (CV%)</th>
              <th>{isPointer ? "ns/hop (A / B)" : "M2_APPROX Sim"}</th>
              <th>Silicon Speedup</th>
              <th>Verdict</th>
            </tr>
          </thead>
          <tbody>
            {points.map((p) => {
              const sig = p.verdict === "SIGNIFICANT";
              return (
                <tr key={`${p.kernel_id}-${p.size}`}>
                  <td>{p.label}</td>
                  <td>{formatWs(p.ws_kb)}</td>
                  <td>
                    {p.med_a_ms.toFixed(2)}ms ({p.cv_a_pct.toFixed(1)}%) / {p.med_b_ms.toFixed(2)}ms (
                    {p.cv_b_pct.toFixed(1)}%)
                  </td>
                  <td>
                    {isPointer && p.ns_per_hop_a !== null && p.ns_per_hop_b !== null
                      ? `${p.ns_per_hop_a.toFixed(2)} / ${p.ns_per_hop_b.toFixed(2)} ns`
                      : p.sim_speedup !== null
                        ? `${p.sim_speedup.toFixed(2)}x`
                        : "skipped"}
                  </td>
                  <td style={{ color: sig ? "var(--x-info)" : "var(--x-warn)", fontWeight: 600 }}>
                    {p.speedup.toFixed(2)}x
                  </td>
                  <td>
                    <span className={`tag ${sig ? "tag-hit" : "tag-miss"}`}>
                      {sig ? `SIGNIFICANT (t=${p.t_stat?.toFixed(1) ?? "0"})` : "REFUSED (CI)"}
                    </span>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </section>
  );
}
