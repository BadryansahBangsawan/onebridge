import { queryOptions } from "@tanstack/react-query";
import { request } from "../../lib/api";

export interface LatencyPerProvider {
  provider: string;
  n: number;
  ttft_ms: number | null;
  provider_ms: number | null;
}

export interface LatencyStats {
  n: number;
  ttft_ms: number | null;
  before_provider_ms: number | null;
  provider_ms: number | null;
  after_commit_ms: number | null;
  per_provider: LatencyPerProvider[];
}

export const keysApi = {
  latency: (last = 50, provider?: string) => {
    const params = new URLSearchParams({ last: String(last) });
    if (provider) params.set("provider", provider);
    return request<LatencyStats>("GET", `/api/admin/stats/latency?${params.toString()}`);
  },
};

export function latencyStatsQuery(last = 50, provider?: string) {
  return queryOptions({
    queryKey: ["stats", "latency", last, provider ?? ""],
    queryFn: () => keysApi.latency(last, provider),
    staleTime: 10_000,
  });
}
