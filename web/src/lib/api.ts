// Typed client for /api/admin. The one place that knows about auth, JSON and the error envelope.
// Shapes mirror ob-server's admin routes (PRD §6); swap for ts-rs generated types once ob-core exports them.

export type AuthMode = "loopback" | "session" | "bearer";

export interface Capabilities {
  browser_login: boolean;
  version: string;
  auth: AuthMode;
  /** OpenAI-compatible base URL for clients, e.g. http://127.0.0.1:20140/v1. */
  api_base: string;
}

export type Scope =
  | { kind: "pool" }
  | { kind: "group"; ref: string }
  | { kind: "account"; ref: string }
  | { kind: "mcp" }
  | { kind: "mcp_admin" };

export interface ApiKey {
  id: string;
  name: string;
  scopes: Scope[];
  created_at_ms: number;
  last_used_at_ms: number | null;
  revoked_at_ms: number | null;
}

export interface CreatedKey {
  key: ApiKey;
  token: string;
}

// ---- Providers, accounts, models (M1 admin contract) ----

export type Health = "healthy" | "limited" | "down" | "idle";
export type Strategy = "rotate" | "lru" | "priority" | "fill-first";

export interface Gates {
  rpm: number;
  concurrency: number;
  queue_wait_ms: number;
  min_interval_ms: number;
}

export interface Provider {
  id: string;
  kind: string;
  display: string;
  enabled: boolean;
  health: Health;
  accounts_ready: number;
  accounts_total: number;
  models: number;
  endpoint: string;
  strategy: Strategy;
  gates: Gates;
  settings: Record<string, unknown>;
  removable: boolean;
}

export interface NewProvider {
  id: string;
  display?: string;
  base_url: string;
  auth: "bearer" | "header" | "none";
  auth_header?: string;
  secret?: string;
  headers?: Record<string, string>;
  model_source: "fetch" | "static";
  models?: string[];
}

export interface ProviderPatch {
  enabled?: boolean;
  strategy?: Strategy;
  gates?: Partial<Gates>;
  settings?: Record<string, unknown>;
  display?: string;
}

export type AccountStatus =
  | "active"
  | "cooling"
  | "expired"
  | "exhausted"
  | "degraded"
  | "quarantined"
  | "paused"
  | "unknown";

export interface QuotaBucket {
  bucket: string;
  group?: string;
  remaining: number;
  total?: number;
  reset_at_ms?: number;
  synthetic: boolean;
}

export interface Account {
  id: string;
  provider: string;
  name: string;
  label: string;
  group: string;
  plan: string;
  priority: number;
  status: AccountStatus;
  status_reason: string;
  cooldown_until_ms?: number;
  quota: QuotaBucket[];
  details: Record<string, unknown>;
  proxy_url_set: boolean;
  secret_hint: string;
  last_used_ms?: number;
  created_at_ms: number;
}

export interface AccountFilters {
  provider?: string;
  status?: string;
  q?: string;
}

export interface NewAccount {
  provider: string;
  name: string;
  label?: string;
  group?: string;
  secret: string;
  plan?: string;
  priority?: number;
  proxy_url?: string;
}

export interface AccountPatch {
  label?: string;
  group?: string;
  priority?: number;
  plan?: string;
  proxy_url?: string;
  status?: "paused" | "active";
}

export interface ModelCaps {
  tools: boolean;
  vision: boolean;
  reasoning: boolean;
}

export interface Model {
  id: string;
  provider: string;
  upstream_id: string;
  display?: string;
  context?: number;
  caps: ModelCaps | null;
  status: "ok" | "limited" | "down" | "unknown";
  new: boolean;
  gone: boolean;
  last_seen_ms: number;
}

export interface TestResult {
  ok: boolean;
  model: string;
  account_id?: string;
  ttft_ms?: number;
  latency_ms: number;
  sample?: string;
  error?: { code: string; message: string };
}

export type LoginFlow = "device_code" | "connect_url";
export type LoginState = "pending" | "done" | "failed" | "expired" | "cancelled";

export interface LoginStart {
  id: string;
  provider: string;
  flow: LoginFlow;
  user_code?: string;
  verification_url?: string;
  confirm_code?: string;
  connect_url?: string;
  expires_at_ms: number;
  interval_ms: number;
}

export interface LoginPoll {
  id: string;
  state: LoginState;
  account_id?: string;
  error?: { code: string; message: string };
}

// ---- Overview, logs and usage (M3 admin contract) ----

export interface TokenCounts {
  in: number;
  out: number;
  cached: number;
  reasoning: number;
}

export interface RequestRow {
  id: string;
  ts_ms: number;
  key_id?: string | null;
  key_name?: string | null;
  model: string;
  served_model?: string | null;
  provider?: string | null;
  account_id?: string | null;
  account_name?: string | null;
  status: string;
  error_code?: string | null;
  ttft_ms?: number | null;
  duration_ms: number;
  tokens: TokenCounts;
  failovers: number;
}

export type TimelineKind = "attempt" | "failover" | "commit" | "error" | "done";

export interface TimelineEntry {
  ts_ms: number;
  kind: TimelineKind;
  provider?: string | null;
  account_id?: string | null;
  account_name?: string | null;
  message: string;
  code?: string | null;
}

export interface RequestDetail extends RequestRow {
  timeline: TimelineEntry[];
}

export interface RequestFilters {
  since_ms?: number;
  until_ms?: number;
  provider?: string;
  model?: string;
  account_id?: string;
  key_id?: string;
  status?: string;
  q?: string;
  cursor?: string;
  limit?: number;
}

export interface RequestPage {
  items: RequestRow[];
  next_cursor: string | null;
}

export interface UsageTotals {
  requests: number;
  tokens_in: number;
  tokens_out: number;
  tokens_cached: number;
  tokens_reasoning: number;
  error_rate: number;
  ttft_p50_ms?: number | null;
}

export interface UsageDay {
  day: string;
  requests: number;
  tokens_in: number;
  tokens_out: number;
  tokens_cached: number;
  tokens_reasoning: number;
}

export interface UsageProvider {
  provider: string;
  requests: number;
  tokens: number;
}

export interface UsageModel {
  model: string;
  provider: string;
  requests: number;
  tokens: number;
  success_rate: number;
  ttft_p50_ms?: number | null;
  tokens_per_s?: number | null;
}

export interface UsageReport {
  totals: UsageTotals;
  daily: UsageDay[];
  by_provider: UsageProvider[];
  by_model: UsageModel[];
}

export interface MinuteBucket {
  minute_ms: number;
  requests: number;
  errors: number;
}

export interface OverviewProvider {
  id: string;
  display: string;
  health: Health;
  accounts_ready: number;
  accounts_total: number;
}

export type AttentionKind =
  | "account_expired"
  | "quota_low"
  | "provider_down"
  | "backup_failed"
  | "cookie_rotate_failed";

export interface Attention {
  kind: AttentionKind;
  provider?: string | null;
  account_id?: string | null;
  account_name?: string | null;
  message: string;
  ts_ms: number;
}

export interface ActivityEntry {
  ts_ms: number;
  level: "debug" | "info" | "warn" | "error";
  kind: string;
  provider?: string | null;
  message: string;
}

export interface Overview {
  today: { requests: number; tokens: number; error_rate: number; ttft_p50_ms?: number | null };
  per_minute: MinuteBucket[];
  providers: OverviewProvider[];
  attention: Attention[];
  activity: ActivityEntry[];
}

function query(params: Record<string, string | undefined>): string {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v) q.set(k, v);
  const s = q.toString();
  return s ? `?${s}` : "";
}

export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    readonly retryAfter: number | null = null,
  ) {
    super(message);
    this.name = "ApiError";
  }
}

export function isUnauthorized(err: unknown): boolean {
  return err instanceof ApiError && err.status === 401;
}

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const init: RequestInit = { method, credentials: "same-origin", headers: { accept: "application/json" } };
  if (body !== undefined) {
    init.headers = { accept: "application/json", "content-type": "application/json" };
    init.body = JSON.stringify(body);
  }
  let res: Response;
  try {
    res = await fetch(path, init);
  } catch {
    throw new ApiError(0, "network", "Can't reach OneBridge. Check that the service is running.");
  }
  if (res.status === 204) return undefined as T;
  const text = await res.text();
  let json: unknown;
  try {
    json = text ? JSON.parse(text) : undefined;
  } catch {
    json = undefined;
  }
  if (res.ok) return json as T;

  const retry = Number(res.headers.get("retry-after"));
  const envelope = (json as { error?: { message?: string; code?: string } } | undefined)?.error;
  throw new ApiError(
    res.status,
    envelope?.code ?? `http_${res.status}`,
    envelope?.message ?? `OneBridge answered ${res.status} ${res.statusText}`.trim(),
    Number.isFinite(retry) && retry > 0 ? retry : null,
  );
}

const enc = encodeURIComponent;

export const api = {
  capabilities: () => request<Capabilities>("GET", "/api/admin/capabilities"),
  login: (adminKey: string) => request<void>("POST", "/api/admin/session", { admin_key: adminKey }),
  logout: () => request<void>("DELETE", "/api/admin/session"),
  keys: {
    list: () => request<ApiKey[]>("GET", "/api/admin/keys"),
    create: (name: string, scopes: Scope[]) =>
      request<CreatedKey>("POST", "/api/admin/keys", { name, scopes }),
    revoke: (id: string) => request<void>("DELETE", `/api/admin/keys/${enc(id)}`),
  },
  providers: {
    list: () => request<Provider[]>("GET", "/api/admin/providers"),
    create: (body: NewProvider) => request<Provider>("POST", "/api/admin/providers", body),
    update: (id: string, patch: ProviderPatch) =>
      request<Provider>("PATCH", `/api/admin/providers/${enc(id)}`, patch),
    remove: (id: string) => request<void>("DELETE", `/api/admin/providers/${enc(id)}`),
    test: (id: string, model?: string) =>
      request<TestResult>("POST", `/api/admin/providers/${enc(id)}/test`, model ? { model } : {}),
  },
  accounts: {
    list: (filters: AccountFilters = {}) =>
      request<Account[]>(
        "GET",
        `/api/admin/accounts${query({ provider: filters.provider, status: filters.status, q: filters.q })}`,
      ),
    create: (body: NewAccount) => request<Account>("POST", "/api/admin/accounts", body),
    update: (id: string, patch: AccountPatch) =>
      request<Account>("PATCH", `/api/admin/accounts/${enc(id)}`, patch),
    remove: (id: string) => request<void>("DELETE", `/api/admin/accounts/${enc(id)}`),
    probe: (id: string) => request<Account>("POST", `/api/admin/accounts/${enc(id)}/probe`),
    resetSession: (id: string) => request<void>("POST", `/api/admin/accounts/${enc(id)}/reset-session`),
  },
  loginFlows: {
    start: (body: { provider: string; label?: string; group?: string; proxy_url?: string }) =>
      request<LoginStart>("POST", "/api/admin/login/start", body),
    poll: (id: string) => request<LoginPoll>("GET", `/api/admin/login/${enc(id)}`),
    cancel: (id: string) => request<void>("DELETE", `/api/admin/login/${enc(id)}`),
  },
  models: {
    list: (provider?: string) => request<Model[]>("GET", `/api/admin/models${query({ provider })}`),
    sync: (provider?: string) =>
      request<{ added: number; removed: number; total: number }>(
        "POST",
        "/api/admin/models/sync",
        provider ? { provider } : {},
      ),
    test: (model: string) => request<TestResult>("POST", "/api/admin/models/test", { model }),
  },
  overview: () => request<Overview>("GET", "/api/admin/overview"),
  requests: {
    list: (filters: RequestFilters = {}) =>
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
          q: filters.q,
          cursor: filters.cursor,
          limit: filters.limit?.toString(),
        })}`,
      ),
    get: (id: string) => request<RequestDetail>("GET", `/api/admin/requests/${enc(id)}`),
  },
  usage: (days: 7 | 30 | 112, provider?: string) =>
    request<UsageReport>("GET", `/api/admin/usage${query({ days: String(days), provider })}`),
};
