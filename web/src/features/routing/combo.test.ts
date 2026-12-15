import { describe, expect, it } from "vitest";
import type { ComboStep } from "../../lib/api";
import {
  addStep,
  clampStickiness,
  comboNameError,
  comboSummary,
  missingFromCatalog,
  moveStep,
  removeStep,
  reorderSteps,
  stepState,
} from "./combo";

describe("comboNameError", () => {
  it("accepts the contract's name alphabet", () => {
    expect(comboNameError("coding")).toBeNull();
    expect(comboNameError("fast.2_x-1")).toBeNull();
    expect(comboNameError("a".repeat(48))).toBeNull();
  });

  it("refuses a name another combo already uses", () => {
    expect(comboNameError("fast", ["fast"])).toBe('A combo named "fast" already exists.');
    expect(comboNameError("fast", ["other"])).toBeNull();
  });

  it("rejects names the server would refuse", () => {
    expect(comboNameError("")).not.toBeNull();
    expect(comboNameError("-fast")).not.toBeNull();
    expect(comboNameError("Fast")).not.toBeNull();
    expect(comboNameError("fast lane")).not.toBeNull();
    expect(comboNameError("a".repeat(49))).not.toBeNull();
  });
});

describe("steps", () => {
  it("appends a model once and ignores duplicates", () => {
    expect(addStep(["a"], "b")).toEqual(["a", "b"]);
    expect(addStep(["a"], "a")).toEqual(["a"]);
    expect(addStep(["a"], "")).toEqual(["a"]);
  });

  it("moves a step within bounds and leaves the list untouched at the edges", () => {
    expect(moveStep(["a", "b", "c"], 2, -1)).toEqual(["a", "c", "b"]);
    expect(moveStep(["a", "b", "c"], 0, -1)).toEqual(["a", "b", "c"]);
    expect(moveStep(["a", "b", "c"], 2, 1)).toEqual(["a", "b", "c"]);
  });

  it("reorders steps for drag-and-drop and ignores invalid indices", () => {
    expect(reorderSteps(["a", "b", "c"], 0, 2)).toEqual(["b", "c", "a"]);
    expect(reorderSteps(["a", "b", "c"], 2, 0)).toEqual(["c", "a", "b"]);
    expect(reorderSteps(["a", "b", "c"], 1, 1)).toEqual(["a", "b", "c"]);
    expect(reorderSteps(["a", "b", "c"], -1, 2)).toEqual(["a", "b", "c"]);
  });

  it("removes by position", () => {
    expect(removeStep(["a", "b", "c"], 1)).toEqual(["a", "c"]);
  });

  it("lists steps the catalog no longer has, in order", () => {
    const known = new Set(["gemini/x", "freepi/y"]);
    expect(missingFromCatalog(["freepi/y", "old/z", "gone/q"], known)).toEqual(["old/z", "gone/q"]);
  });

  it("keeps stickiness a whole number inside 0..100", () => {
    expect(clampStickiness(3.7)).toBe(3);
    expect(clampStickiness(-2)).toBe(0);
    expect(clampStickiness(999)).toBe(100);
    expect(clampStickiness(Number.NaN)).toBe(0);
  });
});

describe("stepState", () => {
  const known = new Set(["gemini/x"]);
  const step = (model: string, gone = false): ComboStep => ({ model, gone });

  it("marks a server-reported removal as gone even if the id is still cached", () => {
    expect(stepState(step("gemini/x", true), known)).toBe("gone");
  });

  it("marks a cached model ok and an unseen one unknown", () => {
    expect(stepState(step("gemini/x"), known)).toBe("ok");
    expect(stepState(step("retired/q"), known)).toBe("unknown");
  });
});

describe("comboSummary", () => {
  it("says mode, step count and only a non-zero stickiness", () => {
    const base = { name: "c", updated_at_ms: 0, steps: [{ model: "a", gone: false }] };
    expect(comboSummary({ ...base, mode: "fallback", stickiness: 0 })).toBe("Fallback · 1 step");
    expect(
      comboSummary({
        ...base,
        mode: "round-robin",
        stickiness: 5,
        steps: [
          { model: "a", gone: false },
          { model: "b", gone: false },
        ],
      }),
    ).toBe("Round-robin · 2 steps · sticky 5");
  });
});
