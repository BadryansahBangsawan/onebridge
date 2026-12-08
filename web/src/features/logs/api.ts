// v3 Logs feature API extensions (contract A4 & B5). Uses shared request() so peer routing applies.
import {
  type RequestDetail,
  type RequestFilters,
  type RequestPage,
  request,
  type TimelineEntry,
  type TimelineKind,
} from "../../lib/api";

export type V3TimelineKind = TimelineKind | "received" | "routed" | "first_token";

export interface V3TimelineEntry extends Omit<TimelineEntry, "kind"> {
  kind: V3TimelineKind;
  offset_ms?: number | null;
  model?: string | null;
}

export interface RequestPathHop {
  provider: string;
  account_id?: string | null;
  account_name?: string | null;
  model?: string | null;
  outcome: "failed" | "served" | "skipped";
  code?: string | null;
  duration_ms?: number | null;
}

export interface V3RequestDetail extends Omit<RequestDetail, "timeline"> {
  timeline: V3TimelineEntry[];
  path?: RequestPathHop[];
}

export interface V3RequestFilters extends RequestFilters {
  failovers_only?: boolean;
}

function query(params: Record<string, string | undefined>): string {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v) q.set(k, v);
  const s = q.toString();
  return s ? `?${s}` : "";
}

const enc = encodeURIComponent;

export const logsApi = {
  list: (filters: V3RequestFilters = {}) =>
    request<RequestPage>(
      "GET",
      `/api/admin/requests${query({
        since_ms: filters.since_ms?.toString(),
        until_ms: filters.until_ms?.toString(),
        provider: filters.provider,
        model: filters.model,
        account_id: filters.account_id,
        key_id: filters.key_id,
        status: filters.status,
        error_code: filters.error_code,
        failovers_only: filters.failovers_only ? "true" : undefined,
        q: filters.q,
        cursor: filters.cursor,
        limit: filters.limit?.toString(),
      })}`,
    ),
  get: (id: string) => request<V3RequestDetail>("GET", `/api/admin/requests/${enc(id)}`),
};
