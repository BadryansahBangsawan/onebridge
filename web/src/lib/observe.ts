// Pure formatting and geometry for the Overview, Logs and Usage pages.

import type { Tone } from "../ui/Pill";
import type { RequestRow, TokenCounts } from "./api";

const COMPACT = new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 1 });
const PLAIN = new Intl.NumberFormat("en");
const clock = new Intl.DateTimeFormat("en", { hour: "2-digit", minute: "2-digit", hour12: false });
const dayLabel = new Intl.DateTimeFormat("en", { month: "short", day: "numeric" });
const weekday = new Intl.DateTimeFormat("en", { weekday: "short", timeZone: "UTC" });

/** 1234 → "1.2K"; keeps small counts exact. */
export function compact(n: number): string {
  return Math.abs(n) < 1000 ? PLAIN.format(n) : COMPACT.format(n);
}

export function exact(n: number): string {
  return PLAIN.format(n);
}

export function formatPercent(rate: number): string {
  if (!Number.isFinite(rate)) return "—";
  const pct = rate * 100;
  return `${pct >= 10 ? Math.round(pct) : Math.round(pct * 10) / 10}%`;
}

/** Text colour for a success rate (0 to 1): green from 95%, amber from 80%, red below, neutral without data. */
export function successTone(rate: number | null | undefined): string {
  if (rate == null || !Number.isFinite(rate)) return "text-fg";
  if (rate >= 0.95) return "text-ok";
  return rate >= 0.8 ? "text-warn" : "text-bad";
}

/** Cached tokens are reported inside the input count, so adding them would double count. */
export function totalTokens(t: TokenCounts): number {
  return t.in + t.out + t.reasoning;
}

export function formatClock(ms: number): string {
  return clock.format(ms);
}

export function formatDay(day: string): string {
  return dayLabel.format(new Date(`${day}T00:00:00Z`));
}

export function weekdayInitial(day: string): string {
  return weekday.format(new Date(`${day}T00:00:00Z`)).slice(0, 1);
}

export function requestOk(row: Pick<RequestRow, "status">): boolean {
  return row.status === "ok";
}

export function requestLabel(row: Pick<RequestRow, "status" | "error_code">): string {
  if (row.status === "ok") return "OK";
  return row.error_code ?? (row.status === "error" ? "Error" : row.status);
}

export function requestTone(row: Pick<RequestRow, "status">): Tone {
  return row.status === "ok" ? "ok" : "bad";
}

/** 0 (no traffic) … 4 (busiest cell) for the heatmap. */
export function heatLevel(value: number, max: number): 0 | 1 | 2 | 3 | 4 {
  if (value <= 0 || max <= 0) return 0;
  const share = value / max;
  if (share > 0.75) return 4;
  if (share > 0.5) return 3;
  if (share > 0.25) return 2;
  return 1;
}

export const HEAT_CLASS: Record<0 | 1 | 2 | 3 | 4, string> = {
  0: "bg-panel-2",
  1: "bg-lime/15",
  2: "bg-lime/35",
  3: "bg-lime/60",
  4: "bg-lime",
};

export interface Point {
  x: number;
  y: number;
}

export interface AreaGeometry {
  line: string;
  area: string;
  points: Point[];
}

/** Smooth-free polyline scaled into a width×height box with a top inset for the tallest value. */
export function areaGeometry(values: number[], width: number, height: number, inset = 2): AreaGeometry {
  if (values.length === 0) return { line: "", area: "", points: [] };
  const max = Math.max(1, ...values);
  const step = values.length > 1 ? width / (values.length - 1) : width;
  const points = values.map((v, i) => ({
    x: Math.round(i * step * 100) / 100,
    y: Math.round((height - inset - (v / max) * (height - inset * 2)) * 100) / 100,
  }));
  const line = points.map((p, i) => `${i === 0 ? "M" : "L"}${p.x},${p.y}`).join(" ");
  const first = points[0] as Point;
  const last = points[points.length - 1] as Point;
  const area = `${line} L${last.x},${height} L${first.x},${height} Z`;
  return { line, area, points };
}

/** Smallest value that keeps every segment visible: a one-request sliver stays visible. */
export function safeShare(value: number, total: number): number {
  if (total <= 0) return 0;
  return Math.max(value > 0 ? 0.5 : 0, (value / total) * 100);
}
