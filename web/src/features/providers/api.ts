import {
  ApiError,
  adminPath,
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
  auth?: "bearer" | "header" | "none";
  auth_header?: string;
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

export async function uploadProviderAvatar(id: string, file: File): Promise<ProviderV3> {
  const target = adminPath(`/api/admin/providers/${encodeURIComponent(id)}/avatar`);
  let res: Response;
  try {
    res = await fetch(target, {
      method: "PUT",
      credentials: "same-origin",
      headers: {
        accept: "application/json",
        "content-type": file.type || "application/octet-stream",
        "x-requested-with": "onebridge",
      },
      body: file,
    });
  } catch {
    throw new ApiError(0, "network", "Can't reach OneBridge. Check that the service is running.");
  }
  const text = await res.text();
  let json: unknown;
  try {
    json = text ? JSON.parse(text) : undefined;
  } catch {
    json = undefined;
  }
  if (res.ok) return json as ProviderV3;
  const retry = Number(res.headers.get("retry-after"));
  const envelope = (json as { error?: { message?: string; code?: string } } | undefined)?.error;
  throw new ApiError(
    res.status,
    envelope?.code ?? `http_${res.status}`,
    envelope?.message ?? `OneBridge answered ${res.status} ${res.statusText}`.trim(),
    Number.isFinite(retry) && retry > 0 ? retry : null,
  );
}

export const providersApi = {
  create: (body: NewProviderV3) => request<ProviderV3>("POST", "/api/admin/providers", body),
  update: (id: string, patch: ProviderPatchV3) =>
    request<ProviderV3>("PATCH", `/api/admin/providers/${encodeURIComponent(id)}`, patch),
  uploadAvatar: uploadProviderAvatar,
  deleteAvatar: (id: string) =>
    request<ProviderV3>("DELETE", `/api/admin/providers/${encodeURIComponent(id)}/avatar`),
  testConnection: (body: NewProviderV3) =>
    request<TestConnectionResponse>("POST", "/api/admin/providers/test-connection", body),
};
