import { describe, expect, it } from "vitest";
import type { Model } from "../../lib/api";
import { capLabels } from "../../lib/entities";
import {
  EMPTY_MODEL_VIEW,
  filterModels,
  healthText,
  modelState,
  providerTabs,
  sortModels,
  syncSummary,
} from "./catalog";

function model(partial: Partial<Model> & Pick<Model, "id">): Model {
  return {
    provider: "gemini",
    upstream_id: partial.id.split("/")[1] ?? partial.id,
    caps: { tools: "yes", vision: "no", reasoning: "no" },
    status: "ok",
    new: false,
    gone: false,
    last_seen_ms: 1,
    ...partial,
  };
}

const models = [
  model({
    id: "gemini/gemini-4-hydrogen",
    display: "Gemini 4 Hydrogen",
    caps: { tools: "yes", vision: "yes", reasoning: "yes" },
  }),
  model({ id: "freepi/glm-5.3-flash", provider: "freepi", caps: null, status: "limited", new: true }),
  model({ id: "freepi/deepseek-v4.1-flash", provider: "freepi", gone: true }),
  model({
    id: "free/kilo-auto/free",
    provider: "free",
    caps: { tools: "unknown", vision: "unknown", reasoning: "unknown" },
  }),
];

describe("providerTabs", () => {
  it("builds tabs from the data, busiest first", () => {
    expect(providerTabs(models)).toEqual([
      { provider: "freepi", count: 2 },
      { provider: "free", count: 1 },
      { provider: "gemini", count: 1 },
    ]);
  });
});

describe("filterModels", () => {
  it("filters by provider, capability and text; unknown caps never match a capability", () => {
    expect(filterModels(models, { ...EMPTY_MODEL_VIEW, provider: "freepi" }).map((m) => m.id)).toEqual([
      "freepi/glm-5.3-flash",
      "freepi/deepseek-v4.1-flash",
    ]);
    expect(filterModels(models, { ...EMPTY_MODEL_VIEW, capability: "vision" }).map((m) => m.id)).toEqual([
      "gemini/gemini-4-hydrogen",
    ]);
    expect(filterModels(models, { ...EMPTY_MODEL_VIEW, search: "hydrogen" }).map((m) => m.id)).toEqual([
      "gemini/gemini-4-hydrogen",
    ]);
  });
});

describe("capLabels", () => {
  it("lists only capabilities the provider confirmed", () => {
    expect(capLabels({ tools: "yes", vision: "no", reasoning: "unknown" })).toEqual(["tools"]);
    expect(capLabels({ tools: "unknown", vision: "unknown", reasoning: "unknown" })).toEqual([]);
  });
});

describe("syncSummary", () => {
  it("names every count", () => {
    expect(syncSummary({ added: 12, removed: 2, total: 76 })).toBe("12 added · 2 removed · 76 total");
  });
});

describe("healthText", () => {
  const now = 1_700_000_600_000;

  it("names the state, the reason and when it was checked", () => {
    const m = model({
      id: "fake/model",
      health: "unhealthy",
      health_reason: "model_not_found",
      health_checked_ms: now - 5 * 60_000,
      listed: false,
    });
    expect(healthText(m, now)).toMatch(/^Hidden · Unhealthy \(model_not_found\) · checked 5 minutes ago$/);
  });

  it("says a listed healthy model is listed", () => {
    const m = model({ id: "fake/model", health: "healthy", health_checked_ms: now - 30_000, listed: true });
    expect(healthText(m, now)).toMatch(/^Listed · Healthy · checked 30 seconds ago$/);
  });

  it("says an unchecked model is not checked yet", () => {
    const m = model({ id: "fake/model", health: "unknown", health_checked_ms: null, listed: false });
    expect(healthText(m, now)).toBe("Hidden · Not checked yet");
  });
});

describe("modelState", () => {
  const model = (patch: Partial<Model>): Model =>
    ({
      id: "p/m",
      provider: "p",
      upstream_id: "m",
      status: "ok",
      listed: true,
      health: "healthy",
      gone: false,
      ...patch,
    }) as Model;

  it("says a hidden model is not ready, by its last check", () => {
    expect(modelState(model({ listed: false, health: "unknown" }))).toEqual({
      label: "Not checked",
      tone: "neutral",
    });
    expect(modelState(model({ listed: false, health: "unhealthy" }))).toEqual({
      label: "Failed check",
      tone: "bad",
    });
  });

  it("keeps the live router state first", () => {
    expect(modelState(model({ gone: true, listed: false }))).toEqual({ label: "Gone", tone: "bad" });
    expect(modelState(model({ status: "down", listed: false }))).toEqual({
      label: "Not answering",
      tone: "bad",
    });
    expect(modelState(model({ status: "limited" }))).toEqual({ label: "Rate-limited", tone: "warn" });
    expect(modelState(model({}))).toEqual({ label: "Ready", tone: "ok" });
  });
});

describe("sortModels", () => {
  const rows = [
    model({ id: "p/zeta", display: "Zeta", status: "down" }),
    model({ id: "p/alpha", display: "Alpha", status: "limited" }),
    model({ id: "p/beta", display: "Beta", gone: true }),
    model({ id: "p/ready", display: "Ready", status: "ok" }),
  ];
  const ctx = {
    bench: new Map([
      ["p/zeta", 50],
      ["p/alpha", 90],
    ]),
    ttft: new Map([
      ["p/zeta", 1200],
      ["p/beta", 300],
    ]),
  };

  it("keeps catalog order by default", () => {
    expect(sortModels(rows, "", ctx).map((m) => m.id)).toEqual(rows.map((m) => m.id));
  });

  it("sorts by name ascending", () => {
    expect(sortModels(rows, "name", ctx).map((m) => m.id)).toEqual([
      "p/alpha",
      "p/beta",
      "p/ready",
      "p/zeta",
    ]);
  });

  it("sorts by bench score descending with unscored models last", () => {
    expect(sortModels(rows, "bench", ctx).map((m) => m.id)).toEqual([
      "p/alpha",
      "p/zeta",
      "p/beta",
      "p/ready",
    ]);
  });

  it("sorts by TTFT ascending with models without a measurement last", () => {
    expect(sortModels(rows, "ttft", ctx).map((m) => m.id)).toEqual([
      "p/beta",
      "p/zeta",
      "p/alpha",
      "p/ready",
    ]);
  });

  it("sorts by status with ready first and failing states last", () => {
    expect(sortModels(rows, "status", ctx).map((m) => m.id)).toEqual([
      "p/ready",
      "p/alpha",
      "p/beta",
      "p/zeta",
    ]);
  });
});
