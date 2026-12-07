import { describe, expect, it } from "vitest";
import type { Model } from "../../lib/api";
import { capLabels } from "../../lib/entities";
import { EMPTY_MODEL_VIEW, filterModels, providerTabs, syncSummary } from "./catalog";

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
