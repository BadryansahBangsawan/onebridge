import {
  type Gates,
  type NewProvider,
  type Provider,
  type ProviderPatch,
  type ProviderStats24h,
  request,
} from "../../lib/api";

export type UnknownModelsMode = "passthrough" | "strict";

export interface ProviderStats24hV3 extends ProviderStats24h {
  uptime_pct?: number | null;
}

export interface AntigravityProviderStats {
  switches_24h: number;
  weekly_left_pct: number | null;
  reserve: number | null;
}

export interface ProviderV3 extends Omit<Provider, "stats_24h"> {
  stats_24h?: ProviderStats24hV3;
  antigravity?: AntigravityProviderStats;
  unknown_models?: UnknownModelsMode;
  base_url?: string;
  auth?: "bearer" | "header" | "none";
}

export interface NewProviderV3 extends NewProvider {
  unknown_models?: UnknownModelsMode;
  proxy_url?: string;
  gates?: Partial<Gates>;
}

export interface ProviderPatchV3 extends ProviderPatch {
  unknown_models?: UnknownModelsMode;
}

export interface TestConnectionResponse {
  ok: boolean;
  latency_ms: number;
  models_found: number;
  sample_models: string[];
  error: string | null;
}

export const providersApi = {
  create: (body: NewProviderV3) => request<ProviderV3>("POST", "/api/admin/providers", body),
  update: (id: string, patch: ProviderPatchV3) =>
    request<ProviderV3>("PATCH", `/api/admin/providers/${encodeURIComponent(id)}`, patch),
  testConnection: (body: NewProviderV3) =>
    request<TestConnectionResponse>("POST", "/api/admin/providers/test-connection", body),
};
