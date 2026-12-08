import type { RequestRow } from "../../lib/api";
import type { V3RequestFilters, V3TimelineEntry } from "./api";

export type TimeRange = "all" | "15m" | "1h" | "24h" | "7d" | "custom";

export interface LogFilters {
  q: string;
  provider: string;
  status: string;
  account_id?: string;
  key_id?: string;
  error_code?: string;
  failovers_only?: boolean;
}

export interface LogSearchState {
  q: string;
  provider: string;
  status: string;
  account_id: string;
  key_id: string;
  error_code: string;
  failovers_only: boolean;
  range: TimeRange;
  since_ms?: number;
  until_ms?: number;
}

export const EMPTY_FILTERS: LogFilters = {
  q: "",
  provider: "",
  status: "",
  account_id: "",
  key_id: "",
  error_code: "",
  failovers_only: false,
};

export const DEFAULT_LOG_SEARCH: LogSearchState = {
  q: "",
  provider: "",
  status: "",
  account_id: "",
  key_id: "",
  error_code: "",
  failovers_only: false,
  range: "24h",
};

export const STATUS_OPTIONS = [
  { value: "", label: "Any status" },
  { value: "ok", label: "OK only" },
  { value: "error", label: "Errors only" },
];

const VALID_RANGES = new Set<TimeRange>(["all", "15m", "1h", "24h", "7d", "custom"]);

function parseTimeParam(raw: string | null): number | undefined {
  if (!raw) return undefined;
  const trimmed = raw.trim();
  if (!trimmed) return undefined;
  if (/^\d+$/.test(trimmed)) {
    const num = Number(trimmed);
    return Number.isFinite(num) && num > 0 ? num : undefined;
  }
  const parsed = Date.parse(trimmed);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : undefined;
}

export function parseLogSearchParams(input: string | URLSearchParams): LogSearchState {
  const params = typeof input === "string" ? new URLSearchParams(input) : input;
  const statusRaw = params.get("status") ?? "";
  const status = statusRaw === "ok" || statusRaw === "error" ? statusRaw : "";
  const since_ms = parseTimeParam(params.get("since"));
  const until_ms = parseTimeParam(params.get("until"));
  const rangeRaw = params.get("range") as TimeRange | null;
  let range: TimeRange = rangeRaw && VALID_RANGES.has(rangeRaw) ? rangeRaw : "24h";
  if (!rangeRaw && (since_ms !== undefined || until_ms !== undefined)) {
    range = "custom";
  }
  const state: LogSearchState = {
    q: params.get("q") ?? "",
    provider: params.get("provider") ?? "",
    status,
    account_id: params.get("account_id") ?? "",
    key_id: params.get("key_id") ?? "",
    error_code: params.get("error_code") ?? "",
    failovers_only: params.get("failovers_only") === "true" || params.get("failovers_only") === "1",
    range,
  };
  if (range === "custom") {
    if (since_ms !== undefined) state.since_ms = since_ms;
    if (until_ms !== undefined) state.until_ms = until_ms;
  }
  return state;
}

export function serializeLogSearchParams(state: LogSearchState): URLSearchParams {
  const params = new URLSearchParams();
  const q = state.q.trim();
  if (q) params.set("q", q);
  if (state.provider) params.set("provider", state.provider);
  if (state.status) params.set("status", state.status);
  if (state.account_id) params.set("account_id", state.account_id);
  if (state.key_id) params.set("key_id", state.key_id);
  if (state.error_code) params.set("error_code", state.error_code);
  if (state.failovers_only) params.set("failovers_only", "true");
  if (state.range !== "24h") params.set("range", state.range);
  if (state.range === "custom") {
    if (state.since_ms !== undefined) params.set("since", String(state.since_ms));
    if (state.until_ms !== undefined) params.set("until", String(state.until_ms));
  }
  return params;
}

export function toDateTimeLocal(ms: number | undefined): string {
  if (ms === undefined || !Number.isFinite(ms)) return "";
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function fromDateTimeLocal(value: string): number | undefined {
  if (!value.trim()) return undefined;
  const parsed = new Date(value).getTime();
  return Number.isFinite(parsed) ? parsed : undefined;
}

export function hasFilters(f: LogFilters): boolean {
  return Boolean(
    f.q.trim() || f.provider || f.status || f.account_id || f.key_id || f.error_code || f.failovers_only,
  );
}

/** Count of filters living inside the "More filters" drawer (status=ok, error_code, range=all|custom). */
export function extraFilterCount(state: LogSearchState): number {
  let n = 0;
  if (state.status === "ok") n += 1;
  if (state.error_code) n += 1;
  if (state.range === "all" || state.range === "custom") n += 1;
  return n;
}

/** Trims search text and drops empty values so the contract query stays clean. */
export function toRequestFilters(f: LogFilters, extra: V3RequestFilters = {}): V3RequestFilters {
  const q = f.q.trim();
  const out: V3RequestFilters = {
    ...extra,
    q: q || undefined,
    provider: f.provider || undefined,
    status: f.status || undefined,
  };
  if (f.account_id) out.account_id = f.account_id;
  if (f.key_id) out.key_id = f.key_id;
  if (f.error_code) out.error_code = f.error_code;
  if (f.failovers_only) out.failovers_only = true;
  return out;
}

/** Rows from the live feed must still respect the active filters. */
export function matchesFilters(
  row: Pick<
    RequestRow,
    | "id"
    | "model"
    | "served_model"
    | "provider"
    | "account_id"
    | "account_name"
    | "key_id"
    | "key_name"
    | "status"
    | "error_code"
    | "failovers"
  > & { ts_ms?: number },
  f: LogFilters,
  bounds?: { since_ms?: number; until_ms?: number },
): boolean {
  if (f.provider && row.provider !== f.provider) return false;
  if (f.status === "ok" && row.status !== "ok") return false;
  if (f.status === "error" && row.status === "ok") return false;
  if (f.account_id && row.account_id !== f.account_id) return false;
  if (f.key_id && row.key_id !== f.key_id) return false;
  if (f.error_code && row.error_code !== f.error_code) return false;
  if (f.failovers_only && (row.failovers ?? 0) <= 0) return false;
  if (bounds?.since_ms !== undefined && row.ts_ms !== undefined && row.ts_ms < bounds.since_ms) return false;
  if (bounds?.until_ms !== undefined && row.ts_ms !== undefined && row.ts_ms > bounds.until_ms) return false;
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

/** Milliseconds since request start: prefers explicit server `offset_ms` when present, otherwise derives from ts_ms. */
export function timelineOffset(timeline: V3TimelineEntry[], index: number): number {
  const entry = timeline[index];
  if (entry?.offset_ms != null && Number.isFinite(entry.offset_ms)) {
    return Math.max(0, entry.offset_ms);
  }
  const first = timeline[0]?.ts_ms ?? 0;
  return Math.max(0, (entry?.ts_ms ?? first) - first);
}
