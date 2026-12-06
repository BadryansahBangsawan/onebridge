import type { RequestFilters, RequestRow, TimelineEntry } from "../../lib/api";

export interface LogFilters {
  q: string;
  provider: string;
  status: string;
}

export const EMPTY_FILTERS: LogFilters = { q: "", provider: "", status: "" };

export const STATUS_OPTIONS = [
  { value: "", label: "Any status" },
  { value: "ok", label: "OK only" },
  { value: "error", label: "Errors only" },
];

export function hasFilters(f: LogFilters): boolean {
  return Boolean(f.q.trim() || f.provider || f.status);
}

/** Trims search text and drops empty values so the contract query stays clean. */
export function toRequestFilters(f: LogFilters, extra: RequestFilters = {}): RequestFilters {
  const q = f.q.trim();
  return {
    ...extra,
    q: q || undefined,
    provider: f.provider || undefined,
    status: f.status || undefined,
  };
}

/** Rows from the live feed must still respect the active filters. */
export function matchesFilters(
  row: Pick<
    RequestRow,
    "id" | "model" | "served_model" | "provider" | "account_name" | "key_name" | "status" | "error_code"
  >,
  f: LogFilters,
): boolean {
  if (f.provider && row.provider !== f.provider) return false;
  if (f.status === "ok" && row.status !== "ok") return false;
  if (f.status === "error" && row.status === "ok") return false;
  const q = f.q.trim().toLowerCase();
  if (!q) return true;
  return [
    row.id,
    row.model,
    row.served_model ?? "",
    row.provider ?? "",
    row.account_name ?? "",
    row.key_name ?? "",
    row.error_code ?? "",
  ].some((v) => v.toLowerCase().includes(q));
}

/** Milliseconds since the first timeline entry. The request row's `ts_ms` is written when the
 * request ends, so it cannot be the base: every offset would be negative. */
export function timelineOffset(timeline: TimelineEntry[], index: number): number {
  const first = timeline[0]?.ts_ms ?? 0;
  return Math.max(0, (timeline[index]?.ts_ms ?? first) - first);
}
