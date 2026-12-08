import type { Overview, Provider } from "../../lib/api";

/** Additive B1 KPIs from GET /api/admin/overview (optional for older peers). */
export interface OverviewKpis {
  requests_today: number;
  requests_delta_pct: number | null;
  tokens_today: number;
  success_rate: number | null;
  errors_today: number;
  ttft_p50_ms: number | null;
  failovers_today: number;
}

export type OverviewV3 = Overview & {
  kpis?: OverviewKpis;
};

/** Additive B3 Antigravity metadata from GET /api/admin/providers. */
export interface AntigravityStats {
  switches_24h: number;
  weekly_left_pct: number | null;
  reserve: number | null;
}

export type ProviderOverviewV3 = Provider & {
  antigravity?: AntigravityStats;
};
