import type { Model } from "../../lib/api";
import { formatAgo } from "../../lib/format";
import type { Tone } from "../../ui/Pill";

export type Capability = "tools" | "vision" | "reasoning";

/**
 * `""` is every model the owner kept; `stable` is what clients see in stable listing mode
 * (docs/specs/stable-models.md); `removed` is the restore list (docs/specs/remove-model.md).
 */
export type StateFilter = "" | "stable" | "gone" | "removed";

export interface ModelView {
  search: string;
  provider: string;
  capability: "" | Capability;
  state: StateFilter;
}

export const EMPTY_MODEL_VIEW: ModelView = { search: "", provider: "", capability: "", state: "" };

export function matchesState(m: Model, state: StateFilter): boolean {
  if (state === "removed") return m.removed === true;
  if (m.removed) return false;
  if (state === "stable") return m.stable === true;
  return state !== "gone" || m.gone;
}

export function providerTabs(models: Model[]): { provider: string; count: number }[] {
  const map = new Map<string, number>();
  for (const m of models) map.set(m.provider, (map.get(m.provider) ?? 0) + 1);
  return [...map]
    .map(([provider, count]) => ({ provider, count }))
    .sort((a, b) => b.count - a.count || a.provider.localeCompare(b.provider));
}

export function matchesCapability(m: Model, cap: Capability): boolean {
  return m.caps?.[cap] === "yes";
}

export function filterModels(models: Model[], view: ModelView): Model[] {
  const q = view.search.trim().toLowerCase();
  return models.filter(
    (m) =>
      matchesState(m, view.state) &&
      (!view.provider || m.provider === view.provider) &&
      (!view.capability || matchesCapability(m, view.capability)) &&
      (!q ||
        m.id.toLowerCase().includes(q) ||
        (m.display ?? "").toLowerCase().includes(q) ||
        m.upstream_id.toLowerCase().includes(q)),
  );
}

/** Sync response line, e.g. "12 added · 2 removed · 76 total". */
export function syncSummary(r: { added: number; removed: number; total: number }): string {
  return `${r.added} added · ${r.removed} removed · ${r.total} total`;
}

const HEALTH_LABEL: Record<NonNullable<Model["health"]>, string> = {
  unknown: "Not checked yet",
  healthy: "Healthy",
  unhealthy: "Unhealthy",
};

/** "Hidden · Unhealthy (api_error) · checked 5 minutes ago": the health sweep verdict. */
export function healthText(m: Model, now = Date.now()): string {
  const parts = [m.listed === false ? "Hidden" : "Listed"];
  const health = m.health ?? "unknown";
  parts.push(m.health_reason ? `${HEALTH_LABEL[health]} (${m.health_reason})` : HEALTH_LABEL[health]);
  if (m.health_checked_ms != null) parts.push(`checked ${formatAgo(m.health_checked_ms, now)}`);
  return parts.join(" · ");
}

const STATE: Record<Model["status"], { label: string; tone: Tone }> = {
  ok: { label: "Ready", tone: "ok" },
  limited: { label: "Rate-limited", tone: "warn" },
  down: { label: "Not answering", tone: "bad" },
  unknown: { label: "Unknown", tone: "neutral" },
};

/**
 * The status column. The router's live state comes first; a model it would route but that the
 * health sweep keeps out of `/v1/models` is not "Ready": it reads by its last check.
 */
export function modelState(m: Model): { label: string; tone: Tone } {
  if (m.removed) return { label: "Removed", tone: "neutral" };
  if (m.gone) return { label: "Gone", tone: "bad" };
  if (m.status !== "ok" || m.listed !== false) return STATE[m.status];
  return m.health === "unhealthy"
    ? { label: "Failed check", tone: "bad" }
    : { label: "Not checked", tone: "neutral" };
}
