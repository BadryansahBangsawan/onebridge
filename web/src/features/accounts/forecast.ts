import type { Account } from "../../lib/api";

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;
const WEEK = 7 * DAY;

/**
 * "3h" / "30m" / "2d" for the bucket that runs out soonest. Past ETA means the next request
 * is likely to hit the limit, so it reads as "any minute" rather than a negative number.
 */
export function forecastText(eta: number | undefined, now: number): string | null {
  if (eta === undefined || !Number.isFinite(eta)) return null;
  const left = eta - now;
  if (left < MINUTE) return "any minute";
  if (left < HOUR) return `${Math.max(1, Math.round(left / MINUTE))}m`;
  if (left < DAY) return `${Math.max(1, Math.round(left / HOUR))}h`;
  if (left < WEEK) return `${Math.max(1, Math.round(left / DAY))}d`;
  return `${Math.max(1, Math.round(left / WEEK))}w`;
}

/** The quota bucket with the earliest projection, or null when none has one. */
export function soonestEta(account: Account): { bucket: string; eta: number } | null {
  let best: { bucket: string; eta: number } | null = null;
  for (const q of account.quota) {
    if (q.eta_exhausted_ms === undefined || !Number.isFinite(q.eta_exhausted_ms)) continue;
    if (!best || q.eta_exhausted_ms < best.eta) {
      best = { bucket: q.group ? `${q.bucket} · ${q.group}` : q.bucket, eta: q.eta_exhausted_ms };
    }
  }
  return best;
}
