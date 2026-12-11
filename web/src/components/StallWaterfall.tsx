import type { StallBreakdown } from "../types";

interface Props {
  labelA: string;
  labelB: string;
  a: StallBreakdown;
  b: StallBreakdown;
  totalA: number;
  totalB: number;
}

const SEGMENTS: Array<{
  key: keyof StallBreakdown;
  label: string;
  color: string;
}> = [
  { key: "compute", label: "COMPUTE", color: "var(--x-compute)" },
  { key: "l1", label: "L1 HIT", color: "var(--x-hit)" },
  { key: "l2", label: "L2 STALL", color: "var(--x-l2)" },
  { key: "dram", label: "DRAM STALL", color: "var(--x-miss)" },
  { key: "coherence", label: "COHERENCE", color: "var(--x-coh)" },
  { key: "branch", label: "BRANCH FLUSH", color: "var(--x-branch)" },
];

export function StallWaterfall({ labelA, labelB, a, b, totalA, totalB }: Props) {
  const maxTotal = Math.max(totalA, totalB, 1);

  const renderBar = (title: string, bd: StallBreakdown, total: number, yOffset: number) => {
    let cursor = 0;
    const width = 560;
    const scale = width / maxTotal;
    return (
      <g transform={`translate(12, ${yOffset})`}>
        <text x={0} y={14} fill="var(--x-text)" fontSize={11}>
          {title} — {total.toLocaleString()} cycles
        </text>
        <g transform="translate(0, 22)">
          <rect x={0} y={0} width={width} height={22} fill="#070d08" stroke="var(--x-border)" />
          {SEGMENTS.map((seg) => {
            const val = bd[seg.key];
            if (val <= 0) return null;
            const w = Math.max(2, val * scale);
            const x = cursor;
            cursor += w;
            return (
              <rect
                key={seg.key}
                x={Math.min(x, width - 2)}
                y={1}
                width={Math.min(w, Math.max(2, width - x))}
                height={20}
                fill={seg.color}
              >
                <title>{`${seg.label}: ${val.toLocaleString()} cycles`}</title>
              </rect>
            );
          })}
        </g>
      </g>
    );
  };

  return (
    <div className="panel">
      <div className="panel-header">
        <h2 className="panel-title">Stall-Cycle Waterfall</h2>
        <div className="legend">
          {SEGMENTS.map((seg) => (
            <span key={seg.key} className="legend-item">
              <span className="swatch" style={{ background: seg.color }} />
              {seg.label}
            </span>
          ))}
        </div>
      </div>

      <svg className="svg-scope" viewBox="0 0 584 128" role="img" aria-label="Stall cycle breakdown comparison">
        {renderBar(`A: ${labelA}`, a, totalA, 8)}
        {renderBar(`B: ${labelB}`, b, totalB, 68)}
      </svg>

      <div className="table-scroll" style={{ marginTop: 10 }} tabIndex={0} role="region" aria-label="Stall cycle breakdown table">
        <table>
          <thead>
            <tr>
              <th>Variant</th>
              <th>Compute</th>
              <th>L1 Hit</th>
              <th>L2</th>
              <th>DRAM</th>
              <th>Coherence</th>
              <th>Branch</th>
              <th>Total</th>
            </tr>
          </thead>
          <tbody>
            {[
              { name: "A", bd: a, total: totalA },
              { name: "B", bd: b, total: totalB },
            ].map((row) => (
              <tr key={row.name}>
                <td>{row.name}</td>
                <td>{row.bd.compute.toLocaleString()}</td>
                <td>{row.bd.l1.toLocaleString()}</td>
                <td>{row.bd.l2.toLocaleString()}</td>
                <td style={{ color: row.bd.dram > 0 ? "var(--x-miss)" : undefined }}>
                  {row.bd.dram.toLocaleString()}
                </td>
                <td style={{ color: row.bd.coherence > 0 ? "var(--x-coh)" : undefined }}>
                  {row.bd.coherence.toLocaleString()}
                </td>
                <td style={{ color: row.bd.branch > 0 ? "var(--x-branch)" : undefined }}>
                  {row.bd.branch.toLocaleString()}
                </td>
                <td>
                  <strong>{row.total.toLocaleString()}</strong>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}
