import { describe, expect, it } from "vitest";
import { ApiError } from "../../lib/api";
import type { ProviderV3 } from "./api";
import {
  classifyMergeError,
  defaultDisplayName,
  defaultMergeDefaults,
  defaultTargetId,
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
    expect(defaultTargetId(["alpha", "beta"], "https://inference.freepi.ai/v1")).toBe("freepi");
  });

  it("derives default display name from the label before the public suffix, or target id for IP/localhost", () => {
    expect(defaultDisplayName("https://inference.freepi.ai/v1", "fp")).toBe("freepi");
    expect(defaultDisplayName("https://100milionseek.top/v1", "seek")).toBe("100milionseek");
    expect(defaultDisplayName("https://api.vendor.co.uk/v1", "v")).toBe("vendor");
    expect(defaultDisplayName("http://127.0.0.1:8080/v1", "fp")).toBe("fp");
    expect(defaultDisplayName("http://[::1]:8080/v1", "local")).toBe("local");
    expect(defaultDisplayName("http://localhost:8080/v1", "local")).toBe("local");
  });

  it("defaults target id and display name to an existing provider with accounts when present", () => {
    expect(
      defaultMergeDefaults(
        [
          makeCustom({ id: "fp5", display: "fp5", accounts_total: 0, accounts_ready: 0 }),
          makeCustom({ id: "fpall", display: "FreePi All", accounts_total: 4, accounts_ready: 4 }),
          makeCustom({ id: "fp6", display: "fp6", accounts_total: 0, accounts_ready: 0 }),
        ],
        "https://inference.freepi.ai/v1",
      ),
    ).toEqual({ id: "fpall", display: "FreePi All" });

    expect(
      defaultMergeDefaults(
        [
          makeCustom({ id: "fp1", display: "fp1", accounts_total: 0, accounts_ready: 0 }),
          makeCustom({ id: "fp2", display: "fp2", accounts_total: 0, accounts_ready: 0 }),
        ],
        "https://inference.freepi.ai/v1",
      ),
    ).toEqual({ id: "fp", display: "freepi" });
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
