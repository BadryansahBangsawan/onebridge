import type { TelegramSettingsWithQuota } from "../../lib/adminExtras";
import type {
  AgySettings,
  EgressSettings,
  EgressWrite,
  R2Settings,
  RetentionSettings,
  TelegramSettings,
} from "../../lib/api";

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

// ---- Egress ----

export type ProxyProtocol = "http:" | "https:" | "socks5:" | "socks5h:";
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

export interface EgressEdit {
  value: string;
  clear: boolean;
}

/** Only touched providers are sent: `null` removes a stored proxy, a URL replaces it. */
export function egressWrite(edits: Record<string, EgressEdit>): EgressWrite {
  const out: EgressWrite = {};
  for (const [provider, edit] of Object.entries(edits)) {
    if (edit.clear) out[provider] = { proxy_url: null };
    else if (edit.value.trim()) out[provider] = { proxy_url: edit.value.trim() };
  }
  return out;
}

/** Providers to list in the egress editor: every configured instance plus anything with a proxy. */
export function egressProviders(providers: string[], current: EgressSettings): string[] {
  return [...new Set([...providers, ...Object.keys(current)])].sort((a, b) => a.localeCompare(b));
}

// ---- Telegram ----

export const DEFAULT_TELEGRAM_QUOTA_LOW_PERCENT = 10;

export type NormalizedTelegramSettings = TelegramSettings & {
  quota_low_percent: number;
};

export type TelegramErrors = Partial<Record<"chat_id" | "quota_low_percent", string>>;

export function normalizeTelegram(
  raw: Partial<TelegramSettingsWithQuota> | undefined | null,
): NormalizedTelegramSettings {
  return {
    enabled: Boolean(raw?.enabled),
    chat_id: typeof raw?.chat_id === "string" ? raw.chat_id : "",
    bot_token_set: Boolean(raw?.bot_token_set),
    bot_token_hint: typeof raw?.bot_token_hint === "string" ? raw.bot_token_hint : undefined,
    quota_low_percent:
      typeof raw?.quota_low_percent === "number" && Number.isFinite(raw.quota_low_percent)
        ? raw.quota_low_percent
        : DEFAULT_TELEGRAM_QUOTA_LOW_PERCENT,
  };
}

export function telegramErrors(d: NormalizedTelegramSettings): TelegramErrors {
  const errors: TelegramErrors = {};
  const quota = intError(d.quota_low_percent, 1, 50);
  if (quota) errors.quota_low_percent = quota;
  return errors;
}

export function telegramBody(d: TelegramSettingsWithQuota, token: string): Record<string, unknown> {
  const body: Record<string, unknown> = {
    enabled: d.enabled,
    chat_id: d.chat_id.trim(),
    quota_low_percent: d.quota_low_percent ?? DEFAULT_TELEGRAM_QUOTA_LOW_PERCENT,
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

// ---- agy ----

export type AgyErrors = Partial<Record<keyof AgySettings, string>>;

export function agyErrors(d: AgySettings): AgyErrors {
  const err = intError(d.reserve_percent, 0, 50);
  return err ? { reserve_percent: err } : {};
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

// ---- System ----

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
