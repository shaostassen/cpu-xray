"use client";

import { useState } from "react";
import type { CacheSetRow, TraceFrame } from "../types";

interface Props {
  title: string;
  setsA: CacheSetRow[];
  setsB: CacheSetRow[];
  framesA: TraceFrame[];
  framesB: TraceFrame[];
}

function outcomeTagClass(outcome: string): string {
  if (outcome === "L1_HIT" || outcome === "BR_HIT" || outcome === "COMPUTE") return "tag-hit";
  if (outcome === "L2_HIT") return "tag-warn";
  return "tag-miss";
}

export function CacheHeatmap({ title, setsA, setsB, framesA, framesB }: Props) {
  const [variant, setVariant] = useState<"a" | "b">("a");
  const [cursor, setCursor] = useState(0);

  const sets = variant === "a" ? setsA : setsB;
  const frames = variant === "a" ? framesA : framesB;
  const clampedIdx = Math.min(cursor, Math.max(0, frames.length - 1));
  const frame = frames[clampedIdx];

  return (
    <div className="panel">
      <div className="panel-header">
        <h2 className="panel-title">{title}</h2>
        <div className="btn-row">
          <button
            type="button"
            className={variant === "a" ? "active" : ""}
            aria-pressed={variant === "a"}
            onClick={() => {
              setVariant("a");
              setCursor(0);
            }}
          >
            Inspect A
          </button>
          <button
            type="button"
            className={variant === "b" ? "active" : ""}
            aria-pressed={variant === "b"}
            onClick={() => {
              setVariant("b");
              setCursor(0);
            }}
          >
            Inspect B
          </button>
        </div>
      </div>

      {frames.length > 0 && frame && (
        <div style={{ marginBottom: 12 }}>
          <div className="scrubber-controls">
            <button
              type="button"
              onClick={() => setCursor((c) => Math.max(0, c - 1))}
              aria-label="Previous trace event"
            >
              &lt; Step
            </button>
            <input
              type="range"
              min={0}
              max={frames.length - 1}
              value={clampedIdx}
              onChange={(e) => setCursor(Number(e.target.value))}
              aria-label="Trace event scrubber"
            />
            <button
              type="button"
              onClick={() => setCursor((c) => Math.min(frames.length - 1, c + 1))}
              aria-label="Next trace event"
            >
              Step &gt;
            </button>
          </div>
          <div className="metric-box" style={{ display: "flex", flexWrap: "wrap", gap: 12, alignItems: "center" }}>
            <span className="tag tag-info">#{frame.idx} / core {frame.core}</span>
            <span>pc={frame.pc}</span>
            <span>{frame.op} {frame.addr}</span>
            <span className={`tag ${outcomeTagClass(frame.outcome)}`}>{frame.outcome}</span>
            <span>set={frame.set ?? "-"}</span>
            <span>clock={frame.cycles}c</span>
          </div>
        </div>
      )}

      <div className="legend" style={{ marginBottom: 8 }}>
        <span className="legend-item">
          <span className="swatch" style={{ background: "var(--x-hit)" }} /> E (Exclusive)
        </span>
        <span className="legend-item">
          <span className="swatch" style={{ background: "var(--x-warn)" }} /> M (Modified/Dirty)
        </span>
        <span className="legend-item">
          <span className="swatch" style={{ background: "var(--x-info)" }} /> S (Shared)
        </span>
        <span className="legend-item">Dashed border = Prefetched</span>
      </div>

      <div className="heatmap-grid" tabIndex={0} role="region" aria-label="L1d cache set and way residency">
        {sets.length === 0 ? (
          <div className="metric-sub">No populated cache sets captured.</div>
        ) : (
          sets.map((row) => {
            const isHighlighted = frame?.set === row.set;
            return (
              <div
                key={row.set}
                className="heatmap-row"
                style={{
                  outline: isHighlighted ? "1px solid var(--x-hit)" : undefined,
                  padding: isHighlighted ? "2px" : undefined,
                }}
              >
                <span className="heatmap-set">SET {row.set}</span>
                {row.ways.map((w) => (
                  <div
                    key={w.way}
                    className={`way-cell ${w.valid ? `valid-${w.mesi}` : ""} ${w.prefetched ? "pf" : ""}`}
                    title={`set=${row.set} way=${w.way} mesi=${w.mesi} dirty=${w.dirty} pf=${w.prefetched} tag=${w.tag}`}
                  >
                    <span>{w.valid ? w.mesi : "."}</span>
                    <span>{w.valid ? w.tag.slice(-4) : "-"}</span>
                  </div>
                ))}
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}
