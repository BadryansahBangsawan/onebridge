// v3 Usage feature API extensions (contract B2). Uses shared request() so peer routing applies.
import { queryOptions } from "@tanstack/react-query";
import { request, type UsageReport } from "../../lib/api";

export type UsageDays = 7 | 30 | 90 | 112;

export interface UsagePreviousPeriod {
  requests: number;
  tokens: number;
  success_rate?: number | null;
  ttft_p50_ms?: number | null;
}

export interface UsageDailyByProvider {
  day: string;
  provider: string;
  tokens: number;
}

export interface UsagePerformanceModel {
  provider: string;
  model: string;
  requests: number;
  success_rate: number;
  ttft_p50_ms?: number | null;
  tok_s?: number | null;
}

export interface UsagePerformanceKey {
  key_id: string;
  key_name: string;
  requests: number;
  tokens: number;
  success_rate: number;
  ttft_p50_ms?: number | null;
  tok_s?: number | null;
}

export interface UsagePerformance {
  by_model?: UsagePerformanceModel[];
  by_key?: UsagePerformanceKey[];
}

export interface V3UsageReport extends UsageReport {
  previous?: UsagePreviousPeriod | null;
  daily_by_provider?: UsageDailyByProvider[];
  performance?: UsagePerformance | null;
  detail_days?: number | null;
}

function query(params: Record<string, string | undefined>): string {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v) q.set(k, v);
  const s = q.toString();
  return s ? `?${s}` : "";
}

export const usageApi = {
  get: (days: UsageDays, provider?: string, key?: string) =>
    request<V3UsageReport>("GET", `/api/admin/usage${query({ days: String(days), provider, key })}`),
};

export function v3UsageQuery(days: UsageDays, provider?: string, key?: string) {
  return queryOptions({
    queryKey: ["usage", days, provider ?? "", key ?? ""],
    queryFn: () => usageApi.get(days, provider, key),
    staleTime: 30_000,
  });
}
