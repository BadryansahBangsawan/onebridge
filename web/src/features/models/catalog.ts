import type { Model } from "../../lib/api";
import { formatAgo } from "../../lib/format";

export type Capability = "tools" | "vision" | "reasoning";

export interface ModelView {
  search: string;
  provider: string;
  capability: "" | Capability;
}

export const EMPTY_MODEL_VIEW: ModelView = { search: "", provider: "", capability: "" };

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
