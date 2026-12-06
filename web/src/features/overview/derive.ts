import type { MinuteBucket, Overview } from "../../lib/api";

export interface MinutePoint {
  minute_ms: number;
  requests: number;
  errors: number;
}

/** Last `count` minutes ending at `now`, zero-filled so the chart never skips a gap. */
export function lastMinutes(buckets: MinuteBucket[], now: number, count = 60): MinutePoint[] {
  const end = Math.floor(now / 60_000) * 60_000;
  const byMinute = new Map(buckets.map((b) => [b.minute_ms, b]));
  const out: MinutePoint[] = [];
  for (let i = count - 1; i >= 0; i--) {
    const minute_ms = end - i * 60_000;
    const b = byMinute.get(minute_ms);
    out.push({ minute_ms, requests: b?.requests ?? 0, errors: b?.errors ?? 0 });
  }
  return out;
}

export function requestsPerMinute(o: Overview | undefined): number {
  const last = o?.per_minute.at(-1);
  return last?.requests ?? 0;
}

export function sparkValues(o: Overview | undefined, count = 30): number[] {
  const buckets = o?.per_minute ?? [];
  return buckets.slice(-count).map((b) => b.requests);
}

export function attentionTone(kind: string): "warn" | "bad" {
  return kind === "provider_down" || kind === "backup_failed" || kind === "cookie_rotate_failed"
    ? "bad"
    : "warn";
}

export const ATTENTION_LABEL: Record<string, string> = {
  account_expired: "Account expired",
  quota_low: "Quota low",
  provider_down: "Provider down",
  backup_failed: "Backup failed",
  cookie_rotate_failed: "Cookie rotation failed",
};

export function isQuiet(o: Overview | undefined): boolean {
  if (!o) return false;
  return (
    o.today.requests === 0 &&
    o.per_minute.every((b) => b.requests === 0) &&
    o.activity.length === 0 &&
    o.attention.length === 0
  );
}
