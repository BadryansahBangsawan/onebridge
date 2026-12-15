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

export type ModelSort = "" | "name" | "bench" | "ttft" | "status";

export const MODEL_SORTS: { value: ModelSort; label: string }[] = [
  { value: "", label: "Catalog order" },
  { value: "name", label: "Name" },
  { value: "bench", label: "Bench score" },
  { value: "ttft", label: "TTFT" },
  { value: "status", label: "Status" },
];

export interface ModelSortContext {
  bench: ReadonlyMap<string, number>;
  ttft: ReadonlyMap<string, number>;
}

const STATUS_TONE_RANK: Record<Tone, number> = { ok: 0, warn: 1, neutral: 2, bad: 3 };

export function sortModels(models: Model[], sort: ModelSort, ctx: ModelSortContext): Model[] {
  if (!sort) return models;
  const out = [...models];
  switch (sort) {
    case "name":
      return out.sort(
        (a, b) =>
          (a.display || a.upstream_id).localeCompare(b.display || b.upstream_id) || a.id.localeCompare(b.id),
      );
    case "bench":
      return out.sort((a, b) => {
        const av = ctx.bench.get(a.id);
        const bv = ctx.bench.get(b.id);
        if (av === undefined && bv === undefined) return 0;
        if (av === undefined) return 1;
        if (bv === undefined) return -1;
        return bv - av;
      });
    case "ttft":
      return out.sort((a, b) => {
        const av = ctx.ttft.get(a.id);
        const bv = ctx.ttft.get(b.id);
        if (av === undefined && bv === undefined) return 0;
        if (av === undefined) return 1;
        if (bv === undefined) return -1;
        return av - bv;
      });
    case "status": {
      const state = (m: Model) => modelState(m);
      return out.sort(
        (a, b) =>
          STATUS_TONE_RANK[state(a).tone] - STATUS_TONE_RANK[state(b).tone] ||
          state(a).label.localeCompare(state(b).label) ||
          a.id.localeCompare(b.id),
      );
    }
  }
}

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
