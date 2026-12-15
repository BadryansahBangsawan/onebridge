import { type KeyboardEvent, useId, useState } from "react";
import { areaGeometry, HEAT_CLASS, heatLevel } from "../lib/observe";
import { easeOutExpo, motion, useReducedMotion } from "./motion";

function smoothLinePath(points: { x: number; y: number }[], maxY: number, minY: number): string {
  if (points.length === 0) return "";
  const first = points[0];
  if (!first) return "";
  if (points.length === 1) return `M ${first.x} ${first.y}`;
  const clamp = (y: number) => Math.max(minY, Math.min(maxY, y));
  let d = `M ${first.x} ${first.y}`;
  for (let i = 0; i < points.length - 1; i++) {
    const p0 = points[Math.max(0, i - 1)] ?? first;
    const p1 = points[i] ?? first;
    const p2 = points[i + 1] ?? p1;
    const p3 = points[Math.min(points.length - 1, i + 2)] ?? p2;
    const cp1x = Math.round((p1.x + (p2.x - p0.x) / 6) * 10) / 10;
    const cp1y = Math.round(clamp(p1.y + (p2.y - p0.y) / 6) * 10) / 10;
    const cp2x = Math.round((p2.x - (p3.x - p1.x) / 6) * 10) / 10;
    const cp2y = Math.round(clamp(p2.y - (p3.y - p1.y) / 6) * 10) / 10;
    d += ` C ${cp1x} ${cp1y}, ${cp2x} ${cp2y}, ${p2.x} ${p2.y}`;
  }
  return d;
}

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
  ttftFor,
  format = (v) => String(v),
  height = 240,
  mobileHeight,
  hideTicksOnMobile = false,
  name,
}: {
  values: number[];
  errors?: number[];
  ticks?: string[];
  labelFor: (index: number) => string;
  ttftFor?: (index: number) => string | null;
  format?: (value: number) => string;
  height?: number;
  mobileHeight?: number;
  hideTicksOnMobile?: boolean;
  name: string;
}) {
  const rawId = useId();
  const id = rawId.replace(/[^a-zA-Z0-9_-]/g, "");
  const reduce = useReducedMotion() || import.meta.env.MODE === "test";
  const [hover, setHover] = useState<number | null>(null);
  const W = 1000;
  const H = 240;
  const g = areaGeometry(values, W, H, 10);
  const smoothLine = smoothLinePath(g.points, H - 4, 8);
  const firstPt = g.points[0];
  const lastPt = g.points.at(-1);
  const smoothArea =
    smoothLine && firstPt && lastPt ? `${smoothLine} L ${lastPt.x} ${H} L ${firstPt.x} ${H} Z` : g.area;
  const point = hover === null ? null : g.points[hover];
  const peak = values.length > 0 ? Math.max(...values) : 0;
  const maxErr = errors && errors.length > 0 ? Math.max(0, ...errors) : 0;
  const errorBars =
    errors && errors.length > 0 && maxErr > 0
      ? errors
          .map((err, i) => {
            if (err <= 0) return null;
            const step = errors.length > 1 ? W / (errors.length - 1) : W / 2;
            const cx = errors.length > 1 ? i * step : W / 2;
            const barH = Math.max(10, Math.round((err / maxErr) * 44));
            return { idx: i, x: Math.round((cx - 2) * 10) / 10, barH, err };
          })
          .filter((b): b is { idx: number; x: number; barH: number; err: number } => b !== null)
      : [];
  const label = `${name} chart, ${values.length} points, peak ${format(peak)}`;
  const hoveredErr = hover !== null && errors ? (errors[hover] ?? 0) : undefined;
  const hoveredTtft = hover !== null && ttftFor ? ttftFor(hover) : null;

  return (
    <div className="flex flex-col gap-2">
      <div
        className={`relative ${mobileHeight ? "h-[var(--chart-h-sm)] sm:h-[var(--chart-h)]" : ""}`}
        style={
          mobileHeight
            ? ({ "--chart-h": `${height}px`, "--chart-h-sm": `${mobileHeight}px` } as React.CSSProperties)
            : { height }
        }
      >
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
              <stop offset="0%" stopColor="var(--color-lime)" stopOpacity="0.32" />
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
              stroke="rgba(255, 255, 255, 0.05)"
              strokeWidth="1"
              vectorEffect="non-scaling-stroke"
              className="hidden sm:block"
            />
          ))}
          {smoothArea &&
            (reduce ? (
              <path d={smoothArea} fill={`url(#fill-${id})`} />
            ) : (
              <motion.path
                d={smoothArea}
                fill={`url(#fill-${id})`}
                initial={{ opacity: 0 }}
                animate={{ opacity: 1 }}
                transition={{ duration: 0.65, ease: easeOutExpo }}
              />
            ))}
          {errorBars.map((b) => (
            <rect
              key={`bar-${b.x}`}
              x={Math.max(0, b.x - 2)}
              y={H - b.barH}
              width={8}
              height={b.barH}
              rx={3}
              fill="var(--color-bad)"
              fillOpacity={hover === b.idx ? 0.95 : 0.48}
            />
          ))}
          {smoothLine &&
            (reduce ? (
              <path
                d={smoothLine}
                fill="none"
                stroke="var(--color-lime)"
                strokeWidth="2.4"
                strokeLinejoin="round"
                strokeLinecap="round"
                vectorEffect="non-scaling-stroke"
              />
            ) : (
              <motion.path
                d={smoothLine}
                fill="none"
                stroke="var(--color-lime)"
                strokeWidth="2.4"
                strokeLinejoin="round"
                strokeLinecap="round"
                vectorEffect="non-scaling-stroke"
                initial={{ pathLength: 0, opacity: 0.4 }}
                animate={{ pathLength: 1, opacity: 1 }}
                transition={{ duration: 0.85, ease: easeOutExpo }}
              />
            ))}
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
              {hoveredTtft && (
                <div>
                  <p className="text-sm leading-tight font-semibold text-fg num">{hoveredTtft}</p>
                  <p className="text-[10px] text-fg-3">TTFT</p>
                </div>
              )}
            </div>
          </div>
        )}
      </div>
      {ticks && ticks.length > 0 && (
        <div
          className={`items-center justify-between text-[11px] text-fg-3 num ${
            hideTicksOnMobile ? "hidden sm:flex" : "flex"
          }`}
        >
          {ticks.map((t) => (
            <span key={t}>{t}</span>
          ))}
        </div>
      )}
    </div>
  );
}

export function HeatmapLegend() {
  return (
    <div className="flex items-center gap-1.5 text-[11px] text-fg-3">
      <span>Less</span>
      {[0, 1, 2, 3, 4].map((l) => (
        <span key={l} className={`size-3 rounded-[3px] ${HEAT_CLASS[l as 0 | 1 | 2 | 3 | 4]}`} />
      ))}
      <span>More</span>
    </div>
  );
}

/** Token-per-day heatmap: one column per week, Monday-first rows. */
export function Heatmap({
  days,
  format,
  showLegend = false,
  label = "Activity by day",
}: {
  days: { day: string; value: number }[];
  format: (n: number) => string;
  showLegend?: boolean;
  label?: string;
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
  const [active, setActive] = useState<number | null>(null);
  // The same text every cell shows on hover, so a tap and the keyboard read what the mouse does.
  const dayText = (index: number) => {
    const day = days[index];
    return day ? `${day.day}: ${format(day.value)}` : "";
  };
  const move = (event: KeyboardEvent) => {
    const step =
      event.key === "ArrowRight"
        ? 1
        : event.key === "ArrowLeft"
          ? -1
          : event.key === "ArrowDown"
            ? 7
            : event.key === "ArrowUp"
              ? -7
              : event.key === "Home"
                ? -Infinity
                : event.key === "End"
                  ? Infinity
                  : 0;
    if (step === 0 || days.length === 0) return;
    event.preventDefault();
    const current = active ?? (step > 0 ? -1 : days.length);
    const next = Math.max(0, Math.min(days.length - 1, current + step));
    setActive(next);
    // Real roving focus: the day's own cell takes the focus, so the browser announces its
    // label once instead of only a live caption.
    const nextCell = event.currentTarget.querySelectorAll("button")[next];
    nextCell?.focus();
  };
  return (
    <div className="flex flex-col gap-2">
      <div className="flex items-stretch gap-2.5">
        <div className="hidden w-7 shrink-0 grid-rows-7 gap-1 text-[11px] leading-none text-fg-3 sm:grid">
          {["Mon", "", "Wed", "", "Fri", "", ""].map((dayLabel, i) => (
            <span key={dayLabel || `row-${i}`} className="flex items-center">
              {dayLabel}
            </span>
          ))}
        </div>
        <div className="min-w-0 flex-1">
          {/* biome-ignore lint/a11y/useSemanticElements: roving-tabindex day cells read by arrow keys and a live caption */}
          <div
            data-heatmap-grid=""
            className="grid justify-between gap-1 rounded-[6px]"
            style={{ gridTemplateColumns: `repeat(${Math.max(1, columns.length)}, minmax(0, 22px))` }}
            role="group"
            aria-label={label}
            onKeyDown={move}
            onBlur={(event) => {
              if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
                setActive(null);
              }
            }}
          >
            {columns.map((col, ci) => (
              <div key={col[0]?.day ?? `week-${ci}`} className="flex flex-col gap-1">
                {col.map((d, ri) => {
                  const index = ci * 7 + ri;
                  return (
                    <button
                      type="button"
                      key={d.day}
                      tabIndex={(active ?? 0) === index ? 0 : -1}
                      aria-label={dayText(index)}
                      title={dayText(index)}
                      onClick={() => setActive(index)}
                      onFocus={() => setActive(index)}
                      className={`aspect-square w-full max-w-[22px] max-h-[22px] cursor-pointer rounded-[4px] ${HEAT_CLASS[heatLevel(d.value, max)]} ${
                        active === index ? "ring-2 ring-fg-2" : ""
                      }`}
                    />
                  );
                })}
              </div>
            ))}
          </div>
          {monthLabels.length > 0 && (
            <div className="mt-2 hidden items-center justify-between text-[11px] text-fg-3 sm:flex">
              {monthLabels.map((m) => (
                <span key={`${m.index}-${m.label}`}>{m.label}</span>
              ))}
            </div>
          )}
          {/* A visual echo of the focused cell's label, which the screen reader already
              reads from the button itself. */}
          <p className="mt-1 min-h-[1rem] text-[11px] text-fg-3 num" aria-hidden="true">
            {active === null ? "" : dayText(active)}
          </p>
        </div>
      </div>
      {showLegend && (
        <div className="mt-1 hidden justify-end sm:flex">
          <HeatmapLegend />
        </div>
      )}
    </div>
  );
}
