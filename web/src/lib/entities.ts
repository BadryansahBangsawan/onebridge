import type { Tone } from "../ui/Pill";
import type { Account, AccountStatus, Health, Model, ModelCaps, Provider, Strategy } from "./api";

const KIND_LABEL: Record<string, string> = {
  gemini: "Gemini",
  freecode: "FreeCode",
  freepi: "FreePi",
  free: "Free lane",
  commandcode: "Command Code",
  antigravity: "Antigravity",
  "openai-compat": "OpenAI-compatible",
};

const KIND_COLOR: Record<string, string> = {
  gemini: "#7aa2ff",
  freecode: "#f472b6",
  freepi: "#2dd4bf",
  free: "#a78bfa",
  commandcode: "#fb923c",
  antigravity: "#e4e4e7",
  "openai-compat": "#94a3b8",
};

/** Display name for a provider kind, falling back to the raw id of an instance. */
export function kindLabel(kind: string): string {
  return KIND_LABEL[kind] ?? kind;
}

export function kindColor(kind: string): string {
  return KIND_COLOR[kind] ?? "#94a3b8";
}

export function providerTitle(p: Provider): string {
  return p.display || kindLabel(p.kind);
}

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** The label, else the name; an upstream id with no email (FreeCode's `sub`) reads as "FreeCode 483d79f4". */
export function accountTitle(a: Account): string {
  if (a.label) return a.label;
  return UUID.test(a.name) ? `${kindLabel(a.provider)} ${a.name.slice(0, 8)}` : a.name;
}

/** First letters of a name, for the logo tile. */
export function initials(name: string): string {
  const parts = name
    .trim()
    .split(/[\s_.-]+/)
    .filter(Boolean);
  if (parts.length === 0) return "?";
  const first = parts[0]?.[0] ?? "";
  const second = parts.length > 1 ? (parts[1]?.[0] ?? "") : "";
  return (first + second).toUpperCase();
}

export const HEALTH_LABEL: Record<Health, string> = {
  healthy: "Healthy",
  limited: "Limited",
  down: "Down",
  idle: "Idle",
};

export const HEALTH_TONE: Record<Health, Tone> = {
  healthy: "ok",
  limited: "warn",
  down: "bad",
  idle: "neutral",
};

export const STATUS_LABEL: Record<AccountStatus, string> = {
  active: "Active",
  cooling: "Cooling down",
  expired: "Expired",
  exhausted: "Exhausted",
  degraded: "Degraded",
  quarantined: "Quarantined",
  paused: "Paused",
  unknown: "Unknown",
};

export const STATUS_TONE: Record<AccountStatus, Tone> = {
  active: "ok",
  cooling: "warn",
  expired: "bad",
  exhausted: "bad",
  degraded: "warn",
  quarantined: "bad",
  paused: "neutral",
  unknown: "neutral",
};

export const STRATEGY_LABEL: Record<Strategy, string> = {
  rotate: "Rotate",
  lru: "Least recently used",
  priority: "Priority",
  "fill-first": "Fill first",
  sticky: "Sticky",
};

export const STRATEGY_HINT: Record<Strategy, string> = {
  rotate: "Spread requests across every ready account.",
  lru: "Prefer the account that has been idle longest.",
  priority: "Highest priority first, round-robin inside a priority.",
  "fill-first": "Stay on one account until its quota runs out.",
  sticky: "Stay on one account while its lowest quota stays above the reserve.",
};

export function maskHint(hint: string | undefined): string {
  if (!hint) return "no secret on file";
  return `•••${hint}`;
}

/** `details.handle` / `details.email` when a provider exposes one publicly. */
export function accountSecondary(a: Account): string {
  const d = a.details;
  for (const key of ["handle", "email", "label"]) {
    const v = d[key];
    if (typeof v === "string" && v) return key === "handle" ? `@${v.replace(/^@/, "")}` : v;
  }
  return maskHint(a.secret_hint);
}

export function quotaPercent(remaining: number, total: number | undefined): number | null {
  if (total === undefined || total <= 0) return null;
  return Math.max(0, Math.min(100, Math.round((remaining / total) * 100)));
}

/** Compact context window: 1_048_576 → "1M", 131_072 → "131K". */
export function formatContext(n: number | undefined): string {
  if (!n || n <= 0) return "—";
  if (n >= 1_000_000) return `${Math.round(n / 100_000) / 10}M`.replace(".0M", "M");
  if (n >= 1000) return `${Math.round(n / 1000)}K`;
  return String(n);
}

export function formatMs(ms: number | undefined): string {
  if (ms === undefined) return "—";
  if (ms < 1000) return `${Math.round(ms)} ms`;
  return `${(ms / 1000).toFixed(1)} s`;
}

const modelCapsKeys: (keyof ModelCaps)[] = ["tools", "vision", "reasoning"];

/** Capability chips for a model; `null` caps means the provider didn't say. */
export function capLabels(caps: Model["caps"]): string[] {
  if (caps === null) return [];
  return modelCapsKeys.filter((k) => caps[k] === "yes");
}

export const CAP_LABEL: Record<string, string> = {
  tools: "tools",
  vision: "vision",
  reasoning: "think",
};
