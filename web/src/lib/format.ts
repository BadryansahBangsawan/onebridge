const date = new Intl.DateTimeFormat(undefined, { dateStyle: "medium" });
const dateTime = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
// Pin the UI language: with the system locale unset (LANG=C) ICU resolves to "und" and renders
// short forms ("-30 s") instead of the English copy the rest of the dashboard uses.
const rel = new Intl.RelativeTimeFormat("en", { numeric: "auto" });

export const formatDate = (ms: number) => date.format(ms);
export const formatDateTime = (ms: number) => dateTime.format(ms);

const STEPS: [Intl.RelativeTimeFormatUnit, number][] = [
  ["second", 60],
  ["minute", 60],
  ["hour", 24],
  ["day", 30],
  ["month", 12],
  ["year", Number.POSITIVE_INFINITY],
];

/** "3 minutes ago", "yesterday"; `now` is injectable for tests. */
export function formatAgo(ms: number, now = Date.now()): string {
  let value = (ms - now) / 1000;
  for (const [unit, size] of STEPS) {
    if (Math.abs(value) < size) return rel.format(Math.round(value), unit);
    value /= size;
  }
  return rel.format(Math.round(value), "year");
}
