import type { Combo, ComboStep } from "../../lib/api";

/** Contract: `[a-z0-9][a-z0-9._-]{0,47}`. */
export const COMBO_NAME = /^[a-z0-9][a-z0-9._-]{0,47}$/;

export function comboNameError(name: string, existing: string[] = []): string | null {
  if (!name.trim()) return "Give the combo a name.";
  if (!COMBO_NAME.test(name))
    return "Lowercase letters, digits, '.', '_' or '-', starting with a letter or digit (max 48).";
  if (existing.includes(name.trim())) return `A combo named "${name.trim()}" already exists.`;
  return null;
}

/** Sticky affinity is a request count; anything outside a sane non-zero range is clamped. */
export function clampStickiness(n: number): number {
  if (!Number.isFinite(n)) return 0;
  return Math.max(0, Math.min(100, Math.trunc(n)));
}

export type StepState = "ok" | "gone" | "unknown";

/**
 * A step whose model left the catalog is marked `gone` by the server; one the local catalog has
 * never seen is `unknown`. Both mean a request can fail at that hop, so the editor colours them red.
 */
export function stepState(step: ComboStep, known: Set<string>): StepState {
  if (step.gone) return "gone";
  return known.has(step.model) ? "ok" : "unknown";
}

export function addStep(steps: string[], model: string): string[] {
  return model && !steps.includes(model) ? [...steps, model] : steps;
}

export function moveStep(steps: string[], index: number, delta: -1 | 1): string[] {
  const target = index + delta;
  if (index < 0 || index >= steps.length || target < 0 || target >= steps.length) return steps;
  const next = [...steps];
  const a = next[index] as string;
  const b = next[target] as string;
  next[index] = b;
  next[target] = a;
  return next;
}

/** Drag-and-drop reorder from `fromIndex` to `toIndex`. */
export function reorderSteps(steps: string[], fromIndex: number, toIndex: number): string[] {
  if (
    fromIndex === toIndex ||
    fromIndex < 0 ||
    toIndex < 0 ||
    fromIndex >= steps.length ||
    toIndex >= steps.length
  ) {
    return steps;
  }
  const next = [...steps];
  const [moved] = next.splice(fromIndex, 1);
  if (moved !== undefined) next.splice(toIndex, 0, moved);
  return next;
}

export function removeStep(steps: string[], index: number): string[] {
  return steps.filter((_, i) => i !== index);
}

/** Models in `steps` that the catalog does not have; these need `force` to save. */
export function missingFromCatalog(steps: string[], known: Set<string>): string[] {
  return steps.filter((s) => !known.has(s));
}

export function comboStepModels(combo: Combo): string[] {
  return combo.steps.map((s) => s.model);
}

export function comboSummary(combo: Combo): string {
  const steps = combo.steps.length === 1 ? "1 step" : `${combo.steps.length} steps`;
  return `${combo.mode === "fallback" ? "Fallback" : "Round-robin"} · ${steps}${
    combo.stickiness > 0 ? ` · sticky ${combo.stickiness}` : ""
  }`;
}
