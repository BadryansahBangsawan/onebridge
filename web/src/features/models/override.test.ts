import { describe, expect, it } from "vitest";
import type { ModelWithOverride } from "../../lib/adminExtras";
import { draftFromModel, isOverrideDirty, overrideErrors, overridePatch } from "./override";

const BASE_MODEL: ModelWithOverride = {
  id: "commandcode/z-ai/glm-5.3-flash",
  provider: "commandcode",
  upstream_id: "z-ai/glm-5.3-flash",
  display: "GLM 5.3 Flash",
  context: 128_000,
  caps: { tools: "yes", vision: "no", reasoning: "unknown" },
  status: "ok",
  new: false,
  gone: false,
  overridden: false,
  last_seen_ms: 1_700_000_000_000,
};

describe("model override helpers", () => {
  it("builds a draft from a model and defaults missing caps to unknown", () => {
    expect(draftFromModel(BASE_MODEL)).toEqual({
      display: "GLM 5.3 Flash",
      context: "128000",
      tools: "yes",
      vision: "no",
      reasoning: "unknown",
    });
    expect(draftFromModel({ ...BASE_MODEL, display: undefined, context: undefined, caps: null })).toEqual({
      display: "",
      context: "",
      tools: "unknown",
      vision: "unknown",
      reasoning: "unknown",
    });
  });

  it("validates context window as an optional positive whole number", () => {
    const base = draftFromModel(BASE_MODEL);
    expect(overrideErrors(base)).toEqual({});
    expect(overrideErrors({ ...base, context: "" })).toEqual({});
    expect(overrideErrors({ ...base, context: "0" }).context).toBeTruthy();
    expect(overrideErrors({ ...base, context: "-100" }).context).toBeTruthy();
    expect(overrideErrors({ ...base, context: "12.5" }).context).toBeTruthy();
    expect(overrideErrors({ ...base, context: "abc" }).context).toBeTruthy();
  });

  it("turns blank display/context into null so the server clears those override fields", () => {
    expect(
      overridePatch({
        display: "  Custom Name  ",
        context: "256000",
        tools: "yes",
        vision: "yes",
        reasoning: "no",
      }),
    ).toEqual({
      display: "Custom Name",
      context: 256_000,
      caps: { tools: "yes", vision: "yes", reasoning: "no" },
    });

    expect(
      overridePatch({
        display: "   ",
        context: "",
        tools: "unknown",
        vision: "unknown",
        reasoning: "unknown",
      }),
    ).toEqual({
      display: null,
      context: null,
      caps: { tools: "unknown", vision: "unknown", reasoning: "unknown" },
    });
  });

  it("detects when the draft diverges from the model", () => {
    const draft = draftFromModel(BASE_MODEL);
    expect(isOverrideDirty(draft, BASE_MODEL)).toBe(false);
    expect(isOverrideDirty({ ...draft, vision: "yes" }, BASE_MODEL)).toBe(true);
  });
});
