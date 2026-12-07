import type { ModelOverridePatch, ModelWithOverride } from "../../lib/adminExtras";
import type { Cap } from "../../lib/api";

export interface OverrideDraft {
  display: string;
  context: string;
  tools: Cap;
  vision: Cap;
  reasoning: Cap;
}

export type OverrideErrors = Partial<Record<"context", string>>;

const MAX_CONTEXT = 100_000_000;

export function draftFromModel(model: ModelWithOverride): OverrideDraft {
  return {
    display: model.display ?? "",
    context: model.context != null && model.context > 0 ? String(model.context) : "",
    tools: model.caps?.tools ?? "unknown",
    vision: model.caps?.vision ?? "unknown",
    reasoning: model.caps?.reasoning ?? "unknown",
  };
}

export function overrideErrors(draft: OverrideDraft): OverrideErrors {
  const raw = draft.context.trim();
  if (!raw) return {};
  if (!/^\d+$/.test(raw)) return { context: "Enter a positive whole number of tokens." };
  const n = Number(raw);
  if (!Number.isSafeInteger(n) || n < 1 || n > MAX_CONTEXT) {
    return { context: "Enter a positive whole number of tokens." };
  }
  return {};
}

export function overridePatch(draft: OverrideDraft): ModelOverridePatch {
  const display = draft.display.trim();
  const context = draft.context.trim();
  return {
    display: display ? display : null,
    context: context ? Number(context) : null,
    caps: {
      tools: draft.tools,
      vision: draft.vision,
      reasoning: draft.reasoning,
    },
  };
}

export function isOverrideDirty(draft: OverrideDraft, model: ModelWithOverride): boolean {
  const base = draftFromModel(model);
  return (
    draft.display !== base.display ||
    draft.context !== base.context ||
    draft.tools !== base.tools ||
    draft.vision !== base.vision ||
    draft.reasoning !== base.reasoning
  );
}
