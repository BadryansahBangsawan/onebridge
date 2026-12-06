import { useEffect, useState } from "react";

/**
 * Returns Date.now() on a timer so countdowns tick without every card owning a setInterval.
 * Pass `null` to stop ticking when nothing on screen counts down.
 */
export function useNow(intervalMs: number | null): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (intervalMs === null) return;
    const t = setInterval(() => setNow(Date.now()), intervalMs);
    return () => clearInterval(t);
  }, [intervalMs]);
  return now;
}

/** "2 h 40 m", "45 s", "3 d 4 h" for a future timestamp. */
export function formatCountdown(untilMs: number, now = Date.now()): string {
  let s = Math.max(0, Math.round((untilMs - now) / 1000));
  if (s < 60) return `${s} s`;
  const d = Math.floor(s / 86400);
  s -= d * 86400;
  const h = Math.floor(s / 3600);
  s -= h * 3600;
  const m = Math.floor(s / 60);
  if (d > 0) return `${d} d ${h} h`;
  if (h > 0) return `${h} h ${m} m`;
  return `${m} m`;
}
