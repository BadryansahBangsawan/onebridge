import type { R2Settings, RetentionSettings, TelegramSettings } from "../../lib/api";
import type { TelegramEventKey, TelegramEvents, TelegramSettingsV2 } from "./api";

// ---- Secrets (write-only, PRD §8) ----

/** A blank secret field means "leave the stored one alone", so it is left out of the body. */
export function secretWrite(value: string): string | undefined {
  const v = value.trim();
  return v ? v : undefined;
}

// ---- Numbers ----

export function intError(value: number, min: number, max: number): string | null {
  if (!Number.isFinite(value)) return "Enter a number.";
  if (!Number.isInteger(value)) return "Whole numbers only.";
  if (value < min || value > max) return `Between ${min} and ${max}.`;
  return null;
}

// ---- Retention ----

export type RetentionErrors = Partial<Record<keyof RetentionSettings, string>>;

export function retentionErrors(d: RetentionSettings): RetentionErrors {
  const errors: RetentionErrors = {};
  const request = intError(d.request_days, 1, 365);
  const events = intError(d.events_days, 1, 365);
  const backups = intError(d.backup_keep, 1, 60);
  if (request) errors.request_days = request;
  if (events) errors.events_days = events;
  if (backups) errors.backup_keep = backups;
  return errors;
}

// ---- Egress routes & tunnels ----

const PROXY_PROTOCOLS = new Set<string>(["http:", "https:", "socks5:", "socks5h:"]);

/** Empty means "no proxy"; anything else must be a proxy URL with a host. */
export function proxyUrlError(value: string): string | null {
  const raw = value.trim();
  if (!raw) return null;
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return "Not a valid proxy URL.";
  }
  if (!PROXY_PROTOCOLS.has(url.protocol)) return "Use http, https, socks5 or socks5h.";
  if (!url.hostname) return "The proxy URL needs a host.";
  return null;
}

export type RouteFormErrors = Partial<Record<"name" | "proxy_url", string>>;

export function routeFormErrors({
  name,
  proxy_url,
  requireUrl,
}: {
  name: string;
  proxy_url: string;
  requireUrl: boolean;
}): RouteFormErrors {
  const errors: RouteFormErrors = {};
  if (!name.trim()) errors.name = "Give the route a name.";
  const trimmedUrl = proxy_url.trim();
  if (requireUrl && !trimmedUrl) errors.proxy_url = "Enter a proxy URL.";
  else {
    const urlErr = proxyUrlError(trimmedUrl);
    if (urlErr) errors.proxy_url = urlErr;
  }
  return errors;
}

export type TunnelFormErrors = Partial<Record<"ssh_host" | "remote_port" | "local_port", string>>;

export function tunnelErrors({
  enabled,
  ssh_host,
  remote_port,
  local_port,
}: {
  enabled: boolean;
  ssh_host: string;
  remote_port: string;
  local_port: string;
}): TunnelFormErrors {
  const errors: TunnelFormErrors = {};
  const host = ssh_host.trim();
  if (enabled && !host) errors.ssh_host = "Enter the SSH host.";
  else if (/\s/.test(host)) errors.ssh_host = "SSH host cannot contain spaces.";

  const checkPort = (raw: string, field: "remote_port" | "local_port") => {
    const t = raw.trim();
    if (!t) return;
    const err = intError(Number(t), 1, 65535);
    if (err) errors[field] = err;
  };
  checkPort(remote_port, "remote_port");
  checkPort(local_port, "local_port");
  return errors;
}

// ---- Telegram ----

export const DEFAULT_TELEGRAM_QUOTA_LOW_PERCENT = 10;

export const DEFAULT_TELEGRAM_EVENTS: TelegramEvents = {
  quota_low: true,
  provider_down: true,
  pool_eta: true,
  new_models: true,
  backup_failed: true,
};

const TELEGRAM_EVENT_KEYS: TelegramEventKey[] = [
  "quota_low",
  "provider_down",
  "pool_eta",
  "new_models",
  "backup_failed",
];

export type NormalizedTelegramSettings = TelegramSettings & {
  quota_low_percent: number;
  events: TelegramEvents;
};

export type TelegramErrors = Partial<Record<"chat_id" | "bot_token" | "quota_low_percent", string>>;

export function normalizeTelegram(
  raw: Partial<TelegramSettingsV2> | undefined | null,
): NormalizedTelegramSettings {
  const events: TelegramEvents = { ...DEFAULT_TELEGRAM_EVENTS };
  for (const key of TELEGRAM_EVENT_KEYS) {
    if (raw?.events && typeof raw.events[key] === "boolean") {
      events[key] = raw.events[key] as boolean;
    }
  }
  return {
    enabled: Boolean(raw?.enabled),
    chat_id: typeof raw?.chat_id === "string" ? raw.chat_id : "",
    bot_token_set: Boolean(raw?.bot_token_set),
    bot_token_hint: typeof raw?.bot_token_hint === "string" ? raw.bot_token_hint : undefined,
    quota_low_percent:
      typeof raw?.quota_low_percent === "number" && Number.isFinite(raw.quota_low_percent)
        ? raw.quota_low_percent
        : DEFAULT_TELEGRAM_QUOTA_LOW_PERCENT,
    events,
  };
}

export function isTelegramConfigured(tg: NormalizedTelegramSettings): boolean {
  return tg.bot_token_set || Boolean(tg.chat_id.trim());
}

/** A save needs a chat to post to, and a token until one is stored. */
export function telegramErrors(
  d: NormalizedTelegramSettings,
  token = "",
): TelegramErrors {
  const errors: TelegramErrors = {};
  if (!d.chat_id.trim()) errors.chat_id = "Paste the chat id the bot should post to.";
  if (!d.bot_token_set && !token.trim()) errors.bot_token = "Paste the bot token from @BotFather.";
  const quota = intError(d.quota_low_percent, 1, 50);
  if (quota) errors.quota_low_percent = quota;
  return errors;
}

export function telegramBody(
  d: NormalizedTelegramSettings | TelegramSettingsV2,
  token: string,
): Record<string, unknown> {
  const events: TelegramEvents = { ...DEFAULT_TELEGRAM_EVENTS, ...(d.events ?? {}) };
  const body: Record<string, unknown> = {
    enabled: d.enabled,
    chat_id: (d.chat_id ?? "").trim(),
    quota_low_percent: d.quota_low_percent ?? DEFAULT_TELEGRAM_QUOTA_LOW_PERCENT,
    events,
  };
  const t = secretWrite(token);
  if (t) body.bot_token = t;
  return body;
}

// ---- R2 ----

export type R2Errors = Partial<Record<keyof R2Settings, string>>;

export const DEFAULT_R2_SETTINGS: R2Settings = {
  enabled: false,
  account_id: "",
  bucket: "",
  access_key_id: "",
  secret_set: false,
  secret_hint: undefined,
  prefix: "onebridge/",
  keep_days: 30,
};

/** Fill the contract default shape when an older server returns a partial R2 payload. */
export function normalizeR2(raw: Partial<R2Settings> | undefined | null): R2Settings {
  return {
    enabled: Boolean(raw?.enabled),
    account_id: typeof raw?.account_id === "string" ? raw.account_id : DEFAULT_R2_SETTINGS.account_id,
    bucket: typeof raw?.bucket === "string" ? raw.bucket : DEFAULT_R2_SETTINGS.bucket,
    access_key_id:
      typeof raw?.access_key_id === "string" ? raw.access_key_id : DEFAULT_R2_SETTINGS.access_key_id,
    secret_set: Boolean(raw?.secret_set),
    secret_hint: typeof raw?.secret_hint === "string" ? raw.secret_hint : undefined,
    prefix: typeof raw?.prefix === "string" ? raw.prefix : DEFAULT_R2_SETTINGS.prefix,
    keep_days:
      typeof raw?.keep_days === "number" && Number.isFinite(raw.keep_days)
        ? raw.keep_days
        : DEFAULT_R2_SETTINGS.keep_days,
  };
}

export function isR2Configured(r2: R2Settings): boolean {
  return Boolean(r2.enabled || r2.bucket.trim() || r2.account_id.trim() || r2.secret_set);
}

export function r2Errors(d: R2Settings): R2Errors {
  const errors: R2Errors = {};
  const keep = intError(d.keep_days, 1, 60);
  if (keep) errors.keep_days = keep;
  if (d.enabled && !d.bucket.trim()) errors.bucket = "A bucket is required when backups are on.";
  if (d.enabled && !d.account_id.trim()) errors.account_id = "An account id is required when backups are on.";
  return errors;
}

export function r2Body(d: R2Settings, secret: string): Record<string, unknown> {
  const body: Record<string, unknown> = {
    enabled: d.enabled,
    account_id: d.account_id.trim(),
    bucket: d.bucket.trim(),
    access_key_id: d.access_key_id.trim(),
    prefix: d.prefix.trim(),
    keep_days: d.keep_days,
  };
  const s = secretWrite(secret);
  if (s) body.secret_access_key = s;
  return body;
}

// ---- Peers ----

const LOOPBACK = new Set(["localhost", "127.0.0.1", "::1", "[::1]"]);

function isLoopback(hostname: string): boolean {
  return LOOPBACK.has(hostname) || hostname.endsWith(".localhost");
}

/** Link-local addresses are refused even on loopback (PRD §7 SSRF guard for peers). */
function isLinkLocal(hostname: string): boolean {
  return hostname.startsWith("169.254.") || hostname.startsWith("[fe80:") || hostname.startsWith("fe80:");
}

export function peerUrlError(value: string): string | null {
  const raw = value.trim();
  if (!raw) return "Enter the peer's dashboard URL.";
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return "Not a valid URL.";
  }
  if (url.protocol !== "https:" && url.protocol !== "http:") return "Use an https:// URL.";
  const host = url.hostname.toLowerCase();
  if (isLinkLocal(host)) return "Link-local addresses are not allowed.";
  if (url.protocol === "http:" && !isLoopback(host)) return "Plain http:// is only allowed on loopback.";
  return null;
}

// ---- Transport errors ----

/**
 * reqwest's text for the common failures reads like a stack trace to a person:
 * "error sending request for url (…)" or "upstream connect failed: …". The outer
 * sentence does not say why the connection failed, so a cause is named only when
 * the text itself says it. The url is dropped first: a host called tls.example
 * or timeout.example must not decide what the error means.
 */
export function transportText(raw: string | null | undefined): string {
  const text = (raw ?? "").trim();
  if (!text) return "Could not connect.";
  const cause = text.replace(/url \([^)]*\)/gi, "");
  if (/connection refused/i.test(cause)) return "Could not connect: connection refused.";
  if (/timed? ?out|timeout/i.test(cause)) return "No answer in time.";
  if (/dns|resolve|name or service not known|nodename/i.test(cause)) {
    return "Could not find that host.";
  }
  if (/certificate|tls|ssl/i.test(cause)) return "The connection is not trusted.";
  if (/connect failed|error sending request/i.test(cause)) return "Could not connect.";
  return text;
}

// ---- System ----

/** The server names each doctor check with a short id; the banner reads them as words. */
const DOCTOR_CHECK_NAMES: Record<string, string> = {
  backup: "Backup snapshot",
  config: "Configuration",
  home: "Home folder",
  lock: "Home lock",
  store: "Database",
  "master key": "Master key",
  "store close": "Database shutdown",
};

export function doctorCheckName(id: string): string {
  const known = DOCTOR_CHECK_NAMES[id.toLowerCase()];
  if (known) return known;
  const words = id.replace(/[_-]+/g, " ").trim();
  return words ? words[0].toUpperCase() + words.slice(1) : id;
}

export function formatBytes(n: number): string {
  if (!Number.isFinite(n) || n < 0) return "—";
  if (n < 1024) return `${n} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = n / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 10 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
}

/** "3d 4h", "12m", "40s"; negative or missing uptime reads as unknown. */
export function formatUptime(s: number): string {
  if (!Number.isFinite(s) || s < 0) return "—";
  const secs = Math.floor(s);
  const d = Math.floor(secs / 86_400);
  const h = Math.floor((secs % 86_400) / 3_600);
  const m = Math.floor((secs % 3_600) / 60);
  if (d > 0) return `${d}d ${h}h`;
  if (h > 0) return `${h}h ${m}m`;
  if (m > 0) return `${m}m`;
  return `${secs}s`;
}
