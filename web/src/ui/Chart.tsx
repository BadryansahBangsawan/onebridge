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
  errors,
  ticks,
  labelFor,
  format = (v) => String(v),
  height = 240,
  name,
}: {
  values: number[];
  errors?: number[];
  ticks?: string[];
  labelFor: (index: number) => string;
  format?: (value: number) => string;
  height?: number;
  name: string;
}) {
  const id = useId();
  const [hover, setHover] = useState<number | null>(null);
  const W = 1000;
  const H = 240;
  const g = areaGeometry(values, W, H, 10);
  const point = hover === null ? null : g.points[hover];
  const peak = values.length > 0 ? Math.max(...values) : 0;
  const maxErr = errors && errors.length > 0 ? Math.max(0, ...errors) : 0;
  const errorBars =
    errors && errors.length > 0
      ? errors.map((err, i) => {
          const step = errors.length > 1 ? W / (errors.length - 1) : W / 2;
          const cx = errors.length > 1 ? i * step : W / 2;
          const barH = maxErr > 0 ? Math.max(err > 0 ? 12 : 4, Math.round((err / maxErr) * 48)) : 4;
          return { x: Math.round((cx - 2.5) * 10) / 10, barH, err };
        })
      : [];
  const label = `${name} chart, ${values.length} points, peak ${format(peak)}`;
  const hoveredErr = hover !== null && errors ? (errors[hover] ?? 0) : undefined;

  return (
    <div className="flex flex-col gap-2">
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
          {errorBars.map((b) => (
            <rect
              key={`bar-${b.x}`}
              x={Math.max(0, b.x)}
              y={H - b.barH}
              width={5}
              height={b.barH}
              rx={2.5}
              fill="var(--color-bad)"
              fillOpacity={b.err > 0 ? 0.65 : 0.25}
            />
          ))}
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
              r="4.5"
              fill="var(--color-bg)"
              stroke="var(--color-lime)"
              strokeWidth="2"
              vectorEffect="non-scaling-stroke"
            />
          )}
        </svg>
        {hover !== null && values[hover] !== undefined && (
          <div
            className="pointer-events-none absolute top-3 rounded-xl border border-line-3 bg-elevated/90 px-3 py-2 text-[11px] shadow-xl backdrop-blur-md"
            style={{
              left: `clamp(0px, ${(hover / Math.max(1, values.length - 1)) * 100}%, 100%)`,
              transform: hover < values.length / 2 ? "translateX(8px)" : "translateX(calc(-100% - 8px))",
            }}
          >
            <p className="text-[11px] text-fg-3">{labelFor(hover)}</p>
            <div className="mt-1 flex items-baseline gap-3.5">
              <div>
                <p className="text-sm leading-tight font-semibold text-fg num">
                  {format(values[hover] as number)}
                </p>
                <p className="text-[10px] text-fg-3">requests</p>
              </div>
              {hoveredErr !== undefined && (
                <div>
                  <p
                    className={`text-sm leading-tight font-semibold num ${
                      hoveredErr > 0 ? "text-bad" : "text-fg-2"
                    }`}
                  >
                    {hoveredErr}
                  </p>
                  <p className="text-[10px] text-fg-3">errors</p>
                </div>
              )}
            </div>
          </div>
        )}
      </div>
      {ticks && ticks.length > 0 && (
        <div className="flex items-center justify-between text-[11px] text-fg-3 num">
          {ticks.map((t) => (
            <span key={t}>{t}</span>
          ))}
        </div>
      )}
    </div>
  );
}

/** Token-per-day heatmap: one column per week, Monday-first rows. */
export function Heatmap({
  days,
  format,
  showLegend = true,
}: {
  days: { day: string; value: number }[];
  format: (n: number) => string;
  showLegend?: boolean;
}) {
  const max = Math.max(0, ...days.map((d) => d.value));
  const columns: (typeof days)[] = [];
  for (let i = 0; i < days.length; i += 7) columns.push(days.slice(i, i + 7));
  const monthLabels: { index: number; label: string }[] = [];
  let lastMonth = "";
  const months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
  columns.forEach((col, i) => {
    const first = col[0];
    if (!first) return;
    const month = first.day.slice(0, 7);
    if (month !== lastMonth) {
      const mIdx = Number(first.day.slice(5, 7)) - 1;
      monthLabels.push({ index: i, label: months[mIdx] ?? first.day.slice(5, 7) });
      lastMonth = month;
    }
  });
  return (
    <div className="overflow-x-auto pb-1">
      <div className="flex min-w-fit gap-1.5">
        <div className="hidden flex-col gap-[5px] pr-1.5 pt-[20px] text-[10.5px] leading-[15px] text-fg-3 sm:flex">
          {["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].map((d) => (
            <span key={d} className="h-[15px]">
              {d === "Mon" || d === "Wed" || d === "Fri" ? d : ""}
            </span>
          ))}
        </div>
        <div>
          <div className="mb-1.5 flex gap-[5px] text-[10.5px] text-fg-3">
            {columns.map((col, i) => (
              <span key={col[0]?.day ?? `m${i}`} className="w-[15px] whitespace-nowrap">
                {monthLabels.find((m) => m.index === i)?.label ?? ""}
              </span>
            ))}
          </div>
          <div className="flex gap-[5px]">
            {columns.map((col) => (
              <div key={col[0]?.day ?? "week"} className="flex flex-col gap-[5px]">
                {col.map((d) => (
                  <span
                    key={d.day}
                    title={`${d.day}: ${format(d.value)}`}
                    className={`size-[15px] rounded-[4px] ${HEAT_CLASS[heatLevel(d.value, max)]}`}
                  />
                ))}
              </div>
            ))}
          </div>
        </div>
      </div>
      {showLegend && (
        <div className="mt-2.5 flex items-center justify-end gap-1.5 text-[11px] text-fg-3">
          <span>Less</span>
          {[0, 1, 2, 3, 4].map((l) => (
            <span key={l} className={`size-[12px] rounded-[3px] ${HEAT_CLASS[l as 0 | 1 | 2 | 3 | 4]}`} />
          ))}
          <span>More</span>
        </div>
      )}
    </div>
  );
}
