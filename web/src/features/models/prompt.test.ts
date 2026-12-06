import { describe, expect, it } from "vitest";
import type { SystemPrompt } from "../../lib/api";
import {
  draftFromPrompt,
  EMPTY_PROMPT,
  PROMPT_MAX,
  promptBody,
  promptErrors,
  promptFor,
  promptTargets,
} from "./prompt";

const prompt = (over: Partial<SystemPrompt> = {}): SystemPrompt => ({
  id: "p1",
  target_kind: "model",
  target: "gemini/x",
  mode: "prepend",
  text: "Be brief.",
  enabled: true,
  version: 2,
  updated_at_ms: 0,
  ...over,
});

describe("promptErrors", () => {
  it("needs a target and some text", () => {
    expect(promptErrors(EMPTY_PROMPT)).toEqual({
      target: "Enter the model this applies to.",
      text: "Write the prompt text.",
    });
  });

  it("names the target kind in its message", () => {
    expect(promptErrors({ ...EMPTY_PROMPT, target_kind: "combo" }).target).toBe(
      "Enter the combo this applies to.",
    );
  });

  it("allows exactly 32 KiB and refuses one character more", () => {
    const ok = { ...EMPTY_PROMPT, target: "x", text: "a".repeat(PROMPT_MAX) };
    expect(promptErrors(ok)).toEqual({});
    expect(promptErrors({ ...ok, text: "a".repeat(PROMPT_MAX + 1) }).text).toBe(
      `Keep it under ${PROMPT_MAX} characters.`,
    );
  });
});

describe("promptBody", () => {
  it("trims the target and keeps the text verbatim", () => {
    expect(promptBody({ ...EMPTY_PROMPT, target: " gemini/x ", text: "  keep spaces  " })).toEqual({
      target_kind: "model",
      target: "gemini/x",
      mode: "prepend",
      text: "  keep spaces  ",
      enabled: true,
    });
  });
});

describe("promptFor", () => {
  it("matches target kind and target exactly", () => {
    const list = [prompt(), prompt({ id: "p2", target_kind: "provider", target: "gemini" })];
    expect(promptFor(list, "model", "gemini/x")?.id).toBe("p1");
    expect(promptFor(list, "provider", "gemini")?.id).toBe("p2");
    expect(promptFor(list, "model", "gemini")).toBeUndefined();
  });

  it("round-trips a stored prompt into a draft", () => {
    expect(draftFromPrompt(prompt({ mode: "replace", enabled: false }))).toMatchObject({
      target: "gemini/x",
      mode: "replace",
      enabled: false,
    });
  });
});

describe("promptTargets", () => {
  const sources = { models: ["gemini/x"], combos: ["fast"], providers: ["gemini"] };

  it("offers catalog data per kind and the seeded auto profiles", () => {
    expect(promptTargets("model", sources)).toEqual(["gemini/x"]);
    expect(promptTargets("combo", sources)).toEqual(["fast"]);
    expect(promptTargets("provider", sources)).toEqual(["gemini"]);
    expect(promptTargets("auto", sources)).toContain("auto/fast");
  });
});
