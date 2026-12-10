// Typed client for /api/admin. The one place that knows about auth, JSON and the error envelope.
// Shapes mirror ob-server's admin routes (PRD §6); swap for ts-rs generated types once ob-core exports them.

export type AuthMode = "loopback" | "session" | "bearer";

export interface Capabilities {
  browser_login: boolean;
  version: string;
  auth: AuthMode;
  /** OpenAI-compatible base URL for clients, e.g. http://127.0.0.1:20140/v1. */
  api_base: string;
  /** Short host label (from ONEBRIDGE_HOST_NAME or OS hostname), e.g. "mac" / "bbserver". */
  host_name?: string;
  /** Provider kinds that support interactive login flows on this host (e.g. "commandcode"). */
  login_providers?: string[];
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
  /** Models the key may call (docs/specs/key-model-access.md); empty or absent allows every model. */
  allowed_models?: string[];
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
export type Strategy = "rotate" | "lru" | "priority" | "fill-first" | "sticky";

export interface Gates {
  /** Requests per minute per account; null means no limit. */
  rpm: number | null;
  concurrency: number;
  queue_wait_ms: number;
  min_interval_ms: number;
  /** Sticky only: keep an account while its lowest quota bucket is above this percent. */
  reserve_percent?: number;
}

export interface ProviderStats24h {
  requests: number;
  errors: number;
  success_rate: number | null;
  ttft_p50_ms: number | null;
}

export type AvatarTemplateId =
  | "neko"
  | "kitsune"
  | "usagi"
  | "kuma"
  | "kero"
  | "robo"
  | "hantu"
  | "slime"
  | "tako"
  | "fukuro"
  | "kumo"
  | "saboten";

export type AvatarKind = "letter" | AvatarTemplateId | "upload";

export interface ProviderProfile {
  avatar: AvatarKind;
  color: string | null;
  image_url: string | null;
}

export interface Provider {
  id: string;
  kind: string;
  display: string;
  enabled: boolean;
  health: Health;
  accounts_ready: number;
  /** Non-disabled accounts currently blocked by status or account-wide router gates. */
  accounts_blocked?: number;
  /** Disabled account rows (excluded from readiness without making the provider limited). */
  accounts_disabled?: number;
  accounts_total: number;
  models: number;
  endpoint: string;
  strategy: Strategy;
  gates: Gates;
  settings: Record<string, unknown>;
  removable: boolean;
  /** 24-hour request stats (excluding benchmark traffic). */
  stats_24h?: ProviderStats24h;
  profile?: ProviderProfile;
  /** Upstream base URL for `openai-compat` providers; null for built-in providers. */
  base_url?: string | null;
}

export interface MergeProvidersBody {
  id: string;
  display?: string;
  sources: string[];
  dry_run?: boolean;
}

export interface MergeAccountPreview {
  label: string;
  from: string;
}

export interface MergeAliasPreview {
  from: string;
  to: string;
}

export interface MergeRewrittenCounts {
  keys: number;
  combos: number;
  auto_profiles: number;
  aliases?: number;
}

export interface MergeProvidersResponse {
  id: string;
  display: string;
  base_url: string;
  accounts: MergeAccountPreview[];
  aliases: MergeAliasPreview[];
  rewritten: MergeRewrittenCounts;
  warnings?: string[];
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
  profile?: { avatar: AvatarKind; color: string | null };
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
  /** Projected time this bucket runs out, from the last 60 minutes of use (PRD §5.16). */
  eta_exhausted_ms?: number;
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
  cooldown_reason?: string;
  /** The model a per-model cooldown holds back; absent for an account-wide one. */
  cooldown_model?: string;
  quota: QuotaBucket[];
  details: Record<string, unknown>;
  proxy_url_set: boolean;
  secret_hint: string;
  /** Mac only: the provider leaves this account alone while the agy CLI uses it. */
  linked_to_agy?: boolean;
  /** Optional per-account egress route override id; null/absent uses the provider's route. */
  egress_route?: string | null;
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
  /** Command Code only: selected upstream model ids for this account. */
  models?: string[];
  /** FreePi only: per-account ad reporting toggle (provider setting stays the default). */
  auto_ad?: boolean;
  /** Optional per-account egress route override id; null clears to provider default. */
  egress_route?: string | null;
}

/** A capability as the provider reported it; `unknown` is never treated as support. */
export type Cap = "yes" | "no" | "unknown";

export interface ModelCaps {
  tools: Cap;
  vision: Cap;
  reasoning: Cap;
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
  /** The owner removed it: out of `/v1/models` and routing until restored. */
  removed?: boolean;
  /** Passes the stable rule; in `stable` listing mode only these reach `/v1/models`. */
  stable?: boolean;
  last_seen_ms: number;
  /** Health sweep state; only `listed` models reach `/v1/models` and `auto/*`. */
  health?: "unknown" | "healthy" | "unhealthy";
  health_reason?: string | null;
  health_checked_ms?: number | null;
  listed?: boolean;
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

export interface TestAllItem {
  provider: string;
  ok: boolean;
  /** Not tested (off, no usable account, unknown); absent on servers before 0.1.16. */
  skipped?: boolean;
  model: string | null;
  latency_ms: number | null;
  error: string | null;
}

export interface TestAllResponse {
  results: TestAllItem[];
}

export type LoginFlow = "device_code" | "connect_url" | "popup" | "redirect";
export type LoginState = "pending" | "done" | "failed" | "expired" | "cancelled";

export interface LoginStart {
  id: string;
  provider: string;
  flow: LoginFlow;
  /** Optional peer id when credentials will be forwarded to a peer after sign-in. */
  target_peer?: string | null;
  /** Optional existing account id being re-authenticated in place. */
  account_id?: string | null;
  /** Popup only: what the server is doing while the Chrome window is open. */
  message?: string | null;
  user_code?: string | null;
  verification_url?: string | null;
  confirm_code?: string | null;
  connect_url?: string | null;
  /** Redirect only: the Google consent link to open in any browser. */
  auth_url?: string | null;
  expires_at_ms: number;
  interval_ms: number;
}

export interface LoginPoll {
  id: string;
  state: LoginState;
  target_peer?: string | null;
  account_id?: string | null;
  identity?: string | null;
  identity_bound?: boolean;
  error?: { code: string; message: string } | null;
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
  /** HTTP status the client got; absent from servers older than 0.1.3. */
  http_status?: number | null;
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
  error_code?: string;
  q?: string;
  cursor?: string;
  limit?: number;
}

export interface RequestFacetAccount {
  id: string;
  name: string;
  provider: string;
}

export interface RequestFacetKey {
  id: string;
  name: string;
}

export interface RequestFacets {
  accounts: RequestFacetAccount[];
  keys: RequestFacetKey[];
  error_codes: string[];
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

// ---- Combos, aliases, system prompts (M3 manage contract) ----

export type ComboMode = "fallback" | "round-robin";

export interface ComboStep {
  model: string;
  gone: boolean;
}

export interface Combo {
  name: string;
  mode: ComboMode;
  stickiness: number;
  steps: ComboStep[];
  updated_at_ms: number;
}

export interface NewCombo {
  mode: ComboMode;
  stickiness?: number;
  steps: string[];
  force?: boolean;
}

export type AliasKind = "model" | "prefix";

export interface Alias {
  id: string;
  kind: AliasKind;
  provider: string | null;
  from: string;
  to: string;
  source: "seed" | "user";
}

export interface NewAlias {
  kind: AliasKind;
  provider?: string;
  from: string;
  to: string;
}

export type PromptTargetKind = "model" | "combo" | "auto" | "provider";
export type PromptMode = "prepend" | "append" | "replace";

export interface SystemPrompt {
  id: string;
  target_kind: PromptTargetKind;
  target: string;
  mode: PromptMode;
  text: string;
  enabled: boolean;
  version: number;
  updated_at_ms: number;
}

export interface SystemPromptBody {
  target_kind: PromptTargetKind;
  target: string;
  mode: PromptMode;
  text: string;
  enabled: boolean;
}

// ---- Auto profiles and benchmark (M4 contract) ----

export interface AutoProfileRequired {
  tools: boolean;
  vision: boolean;
  reasoning: boolean;
  min_context: number;
}

export interface AutoProfileWeights {
  success: number;
  ttft: number;
  bench: number;
}

export interface AutoCandidate {
  model: string;
  score: number;
}

export interface AutoProfile {
  name: string;
  required: AutoProfileRequired;
  allow_providers: string[];
  deny_providers: string[];
  weights: AutoProfileWeights;
  /** Current top 3, computed from the last 60-minute snapshot. */
  candidates: AutoCandidate[];
  /** Seed profiles ship with OneBridge; they cannot be deleted. */
  seed: boolean;
}

/** PUT body: the profile without the computed candidates or the seed flag. */
export type AutoProfileBody = Omit<AutoProfile, "candidates" | "seed">;

export interface BenchScores {
  tools: number;
  json: number;
  code: number;
  math: number;
  format: number;
}

export interface BenchRun {
  id: string;
  model: string;
  provider: string;
  started_ms: number;
  score_total: number;
  scores: BenchScores;
  ttft_ms: number;
  tokens_per_s: number;
  tokens_used: number;
}

export interface BenchSettings {
  nightly_budget: Record<string, number>;
  /** Local 24-hour time the nightly bench starts, "HH:MM". */
  hour: string;
}

// ---- Settings sections and system (M3 manage contract) ----

export interface RetentionSettings {
  request_days: number;
  events_days: number;
  backup_keep: number;
}

export interface EgressEntry {
  proxy_url_set: boolean;
  proxy_url_hint?: string | null;
  /** `env`: set by `ONEBRIDGE_EGRESS_<PROVIDER>`, which wins and cannot be edited here. */
  source?: "env" | "settings";
}

export type EgressSettings = Record<string, EgressEntry>;
export type EgressWrite = Record<string, { proxy_url: string | null }>;

export interface TelegramSettings {
  enabled: boolean;
  chat_id: string;
  bot_token_set: boolean;
  bot_token_hint?: string;
}

export interface R2Settings {
  enabled: boolean;
  account_id: string;
  bucket: string;
  access_key_id: string;
  secret_set: boolean;
  secret_hint?: string;
  prefix: string;
  keep_days: number;
}

export interface AgySettings {
  reserve_percent: number;
}

export interface DoctorCheck {
  check: string;
  ok: boolean;
  detail: string;
}

export interface SystemInfo {
  version: string;
  uptime_s: number;
  home: string;
  db_size_bytes: number;
  last_backup_ms?: number | null;
  doctor: DoctorCheck[];
}

export type UpdateState = "idle" | "downloading" | "restarting" | "failed";

export interface UpdateInstallInfo {
  supported: boolean;
  reason?: string | null;
  command?: string | null;
}

export interface UpdateStatus {
  current: string;
  latest: string | null;
  has_update: boolean;
  release_url: string | null;
  published_at: string | null;
  checked_at_ms: number | null;
  check_error: string | null;
  install: UpdateInstallInfo;
  state: UpdateState;
  state_error: string | null;
}

export interface UpdateStartResponse {
  state: UpdateState;
  to: string;
}

export interface SettingsMap {
  retention: RetentionSettings;
  egress: EgressSettings;
  telegram: TelegramSettings;
  r2: R2Settings;
  agy: AgySettings;
  bench: BenchSettings;
}

export type SettingsKey = keyof SettingsMap;

export type PeerStatus = "ok" | "down" | "unknown";

export interface Peer {
  id: string;
  name: string;
  url: string;
  admin_key_hint: string;
  cf_client_id_set: boolean;
  status: PeerStatus;
  last_seen_ms?: number | null;
}

export interface NewPeer {
  name: string;
  url: string;
  admin_key: string;
  cf_client_id?: string;
  cf_client_secret?: string;
}

export interface EgressRouteUsage {
  provider: string;
  accounts: number;
}

export interface EgressRoute {
  id: string;
  name: string;
  kind: "direct" | "tunnel" | "proxy";
  status: "ok" | "down" | "unknown";
  exit_ip_hint: string | null;
  handshake_ms: number | null;
  checked_at: number | null;
  error: string | null;
  proxy_url_hint: string | null;
  used_by: EgressRouteUsage[];
}

export interface PeerTest {
  ok: boolean;
  latency_ms?: number;
  error?: string;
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

const ACTIVE_PEER_KEY = "ob.host.peer";

function readStoredPeer(): string | null {
  try {
    const raw = typeof localStorage !== "undefined" ? localStorage.getItem(ACTIVE_PEER_KEY) : null;
    return raw?.trim() ? raw.trim() : null;
  } catch {
    return null;
  }
}

let activePeerId: string | null = readStoredPeer();
const peerListeners = new Set<() => void>();

/** Currently selected peer id, or null when viewing the local host. */
export function getActivePeer(): string | null {
  return activePeerId;
}

/** Switches the active host for all dashboard admin requests and persists the choice. */
export function setActivePeer(peerId: string | null): void {
  const next = peerId?.trim() ? peerId.trim() : null;
  if (next === activePeerId) return;
  activePeerId = next;
  try {
    if (typeof localStorage !== "undefined") {
      if (next) localStorage.setItem(ACTIVE_PEER_KEY, next);
      else localStorage.removeItem(ACTIVE_PEER_KEY);
    }
  } catch {
    // Ignore storage errors (private browsing, quota); in-memory selection still works.
  }
  for (const fn of peerListeners) fn();
}

export function subscribeActivePeer(fn: () => void): () => void {
  peerListeners.add(fn);
  return () => peerListeners.delete(fn);
}

/** Routes `/api/admin/*` through the peer proxy when a peer is active, skipping local-only paths. */
export function adminPath(path: string, peerId: string | null = activePeerId): string {
  if (!peerId || !path.startsWith("/api/admin/")) return path;
  if (path === "/api/admin/session" || path.startsWith("/api/admin/session/")) return path;
  if (path === "/api/admin/peers" || path.startsWith("/api/admin/peers/")) return path;
  return `/api/admin/peers/${enc(peerId)}/${path.slice("/api/admin/".length)}`;
}

export async function request<T>(
  method: string,
  path: string,
  body?: unknown,
  opts: { local?: boolean } = {},
): Promise<T> {
  const target = opts.local ? path : adminPath(path);
  const init: RequestInit = {
    method,
    credentials: "same-origin",
    headers: { accept: "application/json", "x-requested-with": "onebridge" },
  };
  if (body !== undefined) {
    init.headers = {
      accept: "application/json",
      "content-type": "application/json",
      "x-requested-with": "onebridge",
    };
    init.body = JSON.stringify(body);
  }
  let res: Response;
  try {
    res = await fetch(target, init);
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

function normalizePeer(p: Peer): Peer {
  return (p.status as string) === "healthy" ? { ...p, status: "ok" } : p;
}

export const api = {
  capabilities: () => request<Capabilities>("GET", "/api/admin/capabilities"),
  localCapabilities: () =>
    request<Capabilities>("GET", "/api/admin/capabilities", undefined, { local: true }),
  peerCapabilities: (peerId: string) =>
    request<Capabilities>("GET", `/api/admin/peers/${enc(peerId)}/capabilities`, undefined, { local: true }),
  login: (adminKey: string) =>
    request<void>("POST", "/api/admin/session", { admin_key: adminKey }, { local: true }),
  logout: () => request<void>("DELETE", "/api/admin/session", undefined, { local: true }),
  keys: {
    list: () => request<ApiKey[]>("GET", "/api/admin/keys"),
    create: (name: string, scopes: Scope[], allowed_models: string[] = []) =>
      request<CreatedKey>("POST", "/api/admin/keys", { name, scopes, allowed_models }),
    setModels: (id: string, allowed_models: string[]) =>
      request<ApiKey>("PATCH", `/api/admin/keys/${enc(id)}`, { allowed_models }),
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
    testAll: (providers?: string[]) =>
      request<TestAllResponse>("POST", "/api/admin/test-all", providers ? { providers } : {}),
    merge: (body: MergeProvidersBody) =>
      request<MergeProvidersResponse>("POST", "/api/admin/providers/merge", body),
  },
  accounts: {
    list: (filters: AccountFilters = {}) =>
      request<Account[]>(
        "GET",
        `/api/admin/accounts${query({ provider: filters.provider, status: filters.status, q: filters.q })}`,
      ),
    create: (body: NewAccount, targetPeer?: string) =>
      request<Account>(
        "POST",
        targetPeer ? `/api/admin/peers/${enc(targetPeer)}/accounts` : "/api/admin/accounts",
        body,
      ),
    update: (id: string, patch: AccountPatch) =>
      request<Account>("PATCH", `/api/admin/accounts/${enc(id)}`, patch),
    remove: (id: string) => request<void>("DELETE", `/api/admin/accounts/${enc(id)}`),
    probe: (id: string) => request<Account>("POST", `/api/admin/accounts/${enc(id)}/probe`),
    rotate: (id: string) => request<Account>("POST", `/api/admin/accounts/${enc(id)}/rotate`),
    resetSession: (id: string) => request<void>("POST", `/api/admin/accounts/${enc(id)}/reset-session`),
  },
  egress: {
    routes: () => request<EgressRoute[]>("GET", "/api/admin/egress/routes"),
  },
  loginFlows: {
    start: (body: {
      provider: string;
      target_peer?: string;
      account_id?: string;
      label?: string;
      group?: string;
      proxy_url?: string;
    }) => request<LoginStart>("POST", "/api/admin/login/start", body),
    poll: (id: string) => request<LoginPoll>("GET", `/api/admin/login/${enc(id)}`),
    cancel: (id: string) => request<void>("DELETE", `/api/admin/login/${enc(id)}`),
    /** Finishes a `redirect` sign-in with the address the browser landed on. */
    complete: (id: string, redirectUrl: string) =>
      request<void>("POST", `/api/admin/login/${enc(id)}/complete`, { redirect_url: redirectUrl }),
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
          error_code: filters.error_code,
          q: filters.q,
          cursor: filters.cursor,
          limit: filters.limit?.toString(),
        })}`,
      ),
    get: (id: string) => request<RequestDetail>("GET", `/api/admin/requests/${enc(id)}`),
    facets: () => request<RequestFacets>("GET", "/api/admin/requests/facets"),
  },
  usage: (days: 7 | 30 | 112, provider?: string) =>
    request<UsageReport>("GET", `/api/admin/usage${query({ days: String(days), provider })}`),
  combos: {
    list: () => request<Combo[]>("GET", "/api/admin/combos"),
    put: (name: string, body: NewCombo) => request<Combo>("PUT", `/api/admin/combos/${enc(name)}`, body),
    remove: (name: string) => request<void>("DELETE", `/api/admin/combos/${enc(name)}`),
  },
  aliases: {
    list: () => request<Alias[]>("GET", "/api/admin/aliases"),
    create: (body: NewAlias) => request<Alias>("POST", "/api/admin/aliases", body),
    remove: (id: string) => request<void>("DELETE", `/api/admin/aliases/${enc(id)}`),
  },
  systemPrompts: {
    list: (filters: { target_kind?: PromptTargetKind; target?: string } = {}) =>
      request<SystemPrompt[]>(
        "GET",
        `/api/admin/system-prompts${query({ target_kind: filters.target_kind, target: filters.target })}`,
      ),
    create: (body: SystemPromptBody) => request<SystemPrompt>("POST", "/api/admin/system-prompts", body),
    update: (id: string, body: SystemPromptBody) =>
      request<SystemPrompt>("PUT", `/api/admin/system-prompts/${enc(id)}`, body),
    remove: (id: string) => request<void>("DELETE", `/api/admin/system-prompts/${enc(id)}`),
  },
  autoProfiles: {
    list: () => request<AutoProfile[]>("GET", "/api/admin/auto-profiles"),
    put: (name: string, body: AutoProfileBody) =>
      request<AutoProfile>("PUT", `/api/admin/auto-profiles/${enc(name)}`, body),
    remove: (name: string) => request<void>("DELETE", `/api/admin/auto-profiles/${enc(name)}`),
  },
  bench: {
    list: (model?: string) => request<BenchRun[]>("GET", `/api/admin/bench${query({ model })}`),
    run: (body: { model?: string; provider?: string } = {}) =>
      request<{ queued: number }>("POST", "/api/admin/bench/run", body),
  },
  settings: {
    get: (key: SettingsKey) => request<SettingsMap[SettingsKey]>("GET", `/api/admin/settings/${enc(key)}`),
    put: (key: SettingsKey, value: unknown) =>
      request<SettingsMap[SettingsKey]>("PUT", `/api/admin/settings/${enc(key)}`, value),
    telegramTest: () => request<{ ok: boolean; error?: string }>("POST", "/api/admin/telegram/test"),
  },
  system: () => request<SystemInfo>("GET", "/api/admin/system"),
  update: {
    get: (refresh = false) =>
      request<UpdateStatus>("GET", `/api/admin/update${query({ refresh: refresh ? "1" : undefined })}`),
    apply: (version: string) => request<UpdateStartResponse>("POST", "/api/admin/update", { version }),
  },
  peers: {
    list: async () => (await request<Peer[]>("GET", "/api/admin/peers")).map(normalizePeer),
    create: async (body: NewPeer) => normalizePeer(await request<Peer>("POST", "/api/admin/peers", body)),
    remove: (id: string) => request<void>("DELETE", `/api/admin/peers/${enc(id)}`),
    test: (id: string) => request<PeerTest>("POST", `/api/admin/peers/${enc(id)}/test`),
  },
};
