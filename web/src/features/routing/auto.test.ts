import { describe, expect, it } from "vitest";
import type { AutoProfile } from "../../lib/api";
import {
  type AutoProfileForm,
  candidatePercent,
  emptyAutoForm,
  formFromProfile,
  toAutoProfileBody,
  validateAutoForm,
  weightShares,
} from "./auto";

const PROFILE: AutoProfile = {
  name: "auto/coding",
  required: { tools: true, vision: false, reasoning: false, min_context: 200000 },
  allow_providers: ["freepi", "gemini"],
  deny_providers: ["commandcode"],
  weights: { success: 0.5, ttft: 0.3, bench: 0.2 },
  candidates: [{ model: "freepi/deepseek-v4.1-flash", score: 87.5 }],
  seed: true,
};

describe("auto profile form", () => {
  it("round-trips a profile through the form and back into the PUT body", () => {
    const form = formFromProfile(PROFILE);
    expect(validateAutoForm(form, [PROFILE.name], PROFILE.name)).toEqual({});
    expect(toAutoProfileBody(form)).toEqual({
      name: "auto/coding",
      required: { tools: true, vision: false, reasoning: false, min_context: 200000 },
      allow_providers: ["freepi", "gemini"],
      deny_providers: ["commandcode"],
      weights: { success: 0.5, ttft: 0.3, bench: 0.2 },
    });
  });

  it("splits provider lists on commas and drops repeats", () => {
    const form: AutoProfileForm = {
      ...emptyAutoForm(),
      name: "auto/fast",
      allow: " freepi, gemini, freepi ,, ",
      deny: "commandcode, gemini",
      wSuccess: "1",
    };
    const body = toAutoProfileBody(form);
    expect(body.allow_providers).toEqual(["freepi", "gemini"]);
    expect(body.deny_providers).toEqual(["commandcode", "gemini"]);
  });

  it("rejects a duplicate name when creating but allows keeping its own name", () => {
    const form = { ...emptyAutoForm(), name: "auto/fast", wSuccess: "1" };
    expect(validateAutoForm(form, ["auto/fast"])).toMatchObject({ name: expect.stringMatching(/exists/i) });
    expect(validateAutoForm(form, ["auto/fast"], "auto/fast")).toEqual({});
  });

  it("compares profile names with and without the auto/ prefix", () => {
    const bare = { ...emptyAutoForm(), name: "audit-auto", wSuccess: "1" };
    const prefixed = { ...emptyAutoForm(), name: "auto/audit-auto", wSuccess: "1" };
    expect(validateAutoForm(bare, ["auto/audit-auto"])).toMatchObject({
      name: "A profile with that name already exists.",
    });
    expect(validateAutoForm(prefixed, ["auto/audit-auto"])).toMatchObject({
      name: "A profile with that name already exists.",
    });
    expect(validateAutoForm(bare, ["auto/audit-auto"], "auto/audit-auto")).toEqual({});
  });

  it("requires a usable name, a whole context size and at least one weight", () => {
    const bad = {
      ...emptyAutoForm(),
      name: "Auto Fast",
      min_context: "1.5",
      wSuccess: "0",
      wTtft: "-1",
      wBench: "0",
    };
    const errors = validateAutoForm(bad, []);
    expect(errors.name).toMatch(/lowercase/i);
    expect(errors.min_context).toMatch(/whole number/i);
    expect(errors.wSuccess).toMatch(/above zero/i);
  });

  it("normalizes ob-router 0..sum(weights) candidate scores to 0..100 while preserving already-scaled scores", () => {
    expect(candidatePercent(0.85, { success: 0.5, ttft: 0.3, bench: 0.2 })).toBeCloseTo(85, 1);
    expect(candidatePercent(1.35, { success: 1.0, ttft: 0.2, bench: 1.5 })).toBeCloseTo(50, 1);
    expect(candidatePercent(0, { success: 1.0, ttft: 0.2, bench: 1.5 })).toBe(0);
    expect(candidatePercent(87.5, { success: 0.5, ttft: 0.3, bench: 0.2 })).toBeCloseTo(87.5, 1);
  });

  it("formats normalized weight shares summing to 100%", () => {
    expect(weightShares({ success: 1.0, ttft: 0.2, bench: 1.5 })).toEqual({
      success: 37,
      ttft: 7,
      bench: 56,
    });
  });
});
