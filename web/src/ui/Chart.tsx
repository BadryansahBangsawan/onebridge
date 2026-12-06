import { useId, useState } from "react";
import { areaGeometry, HEAT_CLASS, heatLevel } from "../lib/observe";

/** Tiny trend line for the sidebar pulse card. Pure decoration; the text carries the numbers. */
export function Sparkline({
  values,
  width = 92,
  height = 26,
  className = "",
}: {
  values: number[];
  width?: number;
  height?: number;
  className?: string;
}) {
  const g = areaGeometry(values, width, height, 2);
  return (
    <svg
      width={width}
      height={height}
      viewBox={`0 0 ${width} ${height}`}
      aria-hidden="true"
      className={`overflow-visible ${className}`}
    >
      {g.line && (
        <path
          d={g.line}
          fill="none"
          stroke="var(--color-lime)"
          strokeWidth="1.5"
          strokeLinejoin="round"
          strokeLinecap="round"
        />
      )}
    </svg>
  );
}

/**
 * Single-series area chart with a hover crosshair and tooltip. Scales in a fixed viewBox, so it
 * fills any card width; non-scaling strokes keep the line 2 px at every size.
 */
export function AreaChart({
  values,
  labelFor,
  format = (v) => String(v),
  height = 220,
  name,
}: {
  values: number[];
  labelFor: (index: number) => string;
  format?: (value: number) => string;
  height?: number;
  name: string;
}) {
  const id = useId();
  const [hover, setHover] = useState<number | null>(null);
  const W = 1000;
  const H = 240;
  const g = areaGeometry(values, W, H, 6);
  const point = hover === null ? null : g.points[hover];
  const peak = values.length > 0 ? Math.max(...values) : 0;
  const label = `${name} chart, ${values.length} points, peak ${format(peak)}`;

  return (
    <div className="relative" style={{ height }}>
      <svg
        viewBox={`0 0 ${W} ${H}`}
        preserveAspectRatio="none"
        role="img"
        aria-label={label}
        className="block h-full w-full"
        onPointerMove={(e) => {
          if (values.length === 0) return;
          const rect = e.currentTarget.getBoundingClientRect();
          const x = ((e.clientX - rect.left) / rect.width) * W;
          const step = values.length > 1 ? W / (values.length - 1) : W;
          setHover(Math.max(0, Math.min(values.length - 1, Math.round(x / step))));
        }}
        onPointerLeave={() => setHover(null)}
      >
        <defs>
          <linearGradient id={`fill-${id}`} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor="var(--color-lime)" stopOpacity="0.28" />
            <stop offset="100%" stopColor="var(--color-lime)" stopOpacity="0" />
          </linearGradient>
        </defs>
        {[0.25, 0.5, 0.75, 1].map((f) => (
          <line
            key={f}
            x1="0"
            x2={W}
            y1={H * f}
            y2={H * f}
            stroke="var(--color-line)"
            strokeWidth="1"
            vectorEffect="non-scaling-stroke"
          />
        ))}
        {g.area && <path d={g.area} fill={`url(#fill-${id})`} />}
        {g.line && (
          <path
            d={g.line}
            fill="none"
            stroke="var(--color-lime)"
            strokeWidth="2"
            strokeLinejoin="round"
            strokeLinecap="round"
            vectorEffect="non-scaling-stroke"
          />
        )}
        {point && (
          <line
            x1={point.x}
            x2={point.x}
            y1="0"
            y2={H}
            stroke="var(--color-ring-off)"
            strokeWidth="1"
            strokeDasharray="3 3"
            vectorEffect="non-scaling-stroke"
          />
        )}
        {point && (
          <circle
            cx={point.x}
            cy={point.y}
            r="4"
            fill="var(--color-bg)"
            stroke="var(--color-lime)"
            strokeWidth="2"
            vectorEffect="non-scaling-stroke"
          />
        )}
      </svg>
      {hover !== null && values[hover] !== undefined && (
        <div
          className="pointer-events-none absolute top-1 rounded-lg border border-line-2 bg-raise px-2.5 py-1.5 text-[11px] shadow-lg"
          style={{
            left: `clamp(0px, ${(hover / Math.max(1, values.length - 1)) * 100}%, 100%)`,
            transform: hover < values.length / 2 ? "translateX(0)" : "translateX(-100%)",
          }}
        >
          <p className="text-fg-3">{labelFor(hover)}</p>
          <p className="font-semibold num">{format(values[hover] as number)}</p>
        </div>
      )}
    </div>
  );
}

/** Token-per-day heatmap: one column per week, Monday-first rows. */
export function Heatmap({
  days,
  format,
}: {
  days: { day: string; value: number }[];
  format: (n: number) => string;
}) {
  const max = Math.max(0, ...days.map((d) => d.value));
  const columns: (typeof days)[] = [];
  for (let i = 0; i < days.length; i += 7) columns.push(days.slice(i, i + 7));
  const monthLabels: { index: number; label: string }[] = [];
  let lastMonth = "";
  columns.forEach((col, i) => {
    const first = col[0];
    if (!first) return;
    const month = first.day.slice(0, 7);
    if (month !== lastMonth) {
      monthLabels.push({ index: i, label: first.day.slice(5, 7) });
      lastMonth = month;
    }
  });
  return (
    <div className="overflow-x-auto pb-1">
      <div className="flex min-w-[540px] gap-[3px]">
        <div className="flex flex-col gap-[3px] pr-1.5 pt-[15px] text-[9px] leading-[11px] text-fg-3">
          {["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].map((d) => (
            <span key={d} className="h-[11px]">
              {d.charAt(0)}
            </span>
          ))}
        </div>
        <div>
          <div className="mb-1 flex gap-[3px] text-[9px] text-fg-3">
            {columns.map((col, i) => (
              <span key={col[0]?.day ?? `m${i}`} className="w-[11px] text-center">
                {monthLabels.find((m) => m.index === i)?.label ?? ""}
              </span>
            ))}
          </div>
          <div className="flex gap-[3px]">
            {columns.map((col) => (
              <div key={col[0]?.day ?? "week"} className="flex flex-col gap-[3px]">
                {col.map((d) => (
                  <span
                    key={d.day}
                    title={`${d.day}: ${format(d.value)}`}
                    className={`size-[11px] rounded-[2px] ${HEAT_CLASS[heatLevel(d.value, max)]}`}
                  />
                ))}
              </div>
            ))}
          </div>
        </div>
      </div>
      <div className="mt-2 flex items-center justify-end gap-1.5 text-[10px] text-fg-3">
        <span>Less</span>
        {[0, 1, 2, 3, 4].map((l) => (
          <span key={l} className={`size-[10px] rounded-[2px] ${HEAT_CLASS[l as 0 | 1 | 2 | 3 | 4]}`} />
        ))}
        <span>More</span>
      </div>
    </div>
  );
}
