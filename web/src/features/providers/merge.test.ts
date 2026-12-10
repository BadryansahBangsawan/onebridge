import { describe, expect, it } from "vitest";
import { ApiError } from "../../lib/api";
import type { ProviderV3 } from "./api";
import {
  classifyMergeError,
  defaultTargetId,
  firstHostLabel,
  groupCustomProviders,
  normalizeBaseUrl,
} from "./merge";

function makeCustom(overrides: Partial<ProviderV3> & { id: string }): ProviderV3 {
  return {
    kind: "openai-compat",
    display: overrides.id,
    enabled: true,
    health: "healthy",
    accounts_ready: 1,
    accounts_total: 1,
    models: 3,
    endpoint: `/p/${overrides.id}/v1`,
    strategy: "rotate",
    gates: { rpm: null, concurrency: 2, queue_wait_ms: 30_000, min_interval_ms: 0 },
    settings: {},
    removable: true,
    ...overrides,
  };
}

describe("provider merge helpers", () => {
  it("normalizes base URLs ignoring trailing slashes", () => {
    expect(normalizeBaseUrl("https://inference.freepi.ai/v1/")).toBe("https://inference.freepi.ai/v1");
    expect(normalizeBaseUrl("https://inference.freepi.ai/v1")).toBe("https://inference.freepi.ai/v1");
    expect(normalizeBaseUrl("https://api.example.com/")).toBe("https://api.example.com");
    expect(normalizeBaseUrl("https://api.example.com")).toBe("https://api.example.com");
    expect(normalizeBaseUrl(null)).toBeNull();
    expect(normalizeBaseUrl("   ")).toBeNull();
  });

  it("groups only 2+ openai-compat providers sharing a normalized base_url", () => {
    const entries = groupCustomProviders([
      makeCustom({ id: "fp1", base_url: "https://inference.freepi.ai/v1" }),
      makeCustom({ id: "solo", base_url: "https://api.nexa.dev/v1" }),
      makeCustom({ id: "fp2", base_url: "https://inference.freepi.ai/v1/" }),
      makeCustom({ id: "not-compat", kind: "other", base_url: "https://api.nexa.dev/v1" }),
      makeCustom({ id: "no-url", base_url: null }),
    ]);

    expect(entries).toHaveLength(4);
    expect(entries[0]).toMatchObject({
      kind: "group",
      host: "inference.freepi.ai",
      providers: [expect.objectContaining({ id: "fp1" }), expect.objectContaining({ id: "fp2" })],
    });
    expect(entries[1]).toMatchObject({ kind: "single", provider: expect.objectContaining({ id: "solo" }) });
    expect(entries[2]).toMatchObject({
      kind: "single",
      provider: expect.objectContaining({ id: "not-compat" }),
    });
    expect(entries[3]).toMatchObject({ kind: "single", provider: expect.objectContaining({ id: "no-url" }) });
  });

  it("derives default target id from common prefix without trailing digits, falling back to host label", () => {
    expect(defaultTargetId(["fp1", "fp2", "fp3", "fp4"], "https://inference.freepi.ai/v1")).toBe("fp");
    expect(defaultTargetId(["or-1", "or-2"], "https://openrouter.ai/api/v1")).toBe("or");
    expect(defaultTargetId(["alpha", "beta"], "https://openrouter.ai/api/v1")).toBe("openrouter");
    expect(firstHostLabel("https://inference.freepi.ai/v1")).toBe("inference");
    expect(firstHostLabel("https://openrouter.ai/api/v1")).toBe("openrouter");
  });

  it("routes 409 id_conflict to the id field and source/display errors to their fields", () => {
    expect(classifyMergeError(new ApiError(409, "id_conflict", "Alias 'fp' already exists"))).toEqual({
      field: "id",
      message: "Alias 'fp' already exists",
    });
    expect(
      classifyMergeError(new ApiError(400, "invalid_request", "Sources must share the same auth kind")),
    ).toEqual({
      field: "sources",
      message: "Sources must share the same auth kind",
    });
  });
});
