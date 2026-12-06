import type { PromptMode, PromptTargetKind, SystemPrompt, SystemPromptBody } from "../../lib/api";

/** Contract ceiling for one prompt's text. */
export const PROMPT_MAX = 32 * 1024;

export const TARGET_KIND_LABEL: Record<PromptTargetKind, string> = {
  model: "Model",
  combo: "Combo",
  auto: "Auto profile",
  provider: "Provider",
};

export const PROMPT_MODE_LABEL: Record<PromptMode, string> = {
  prepend: "Prepend",
  append: "Append",
  replace: "Replace",
};

export const PROMPT_MODE_HINT: Record<PromptMode, string> = {
  prepend: "Placed before the client's system prompt.",
  append: "Placed after the client's system prompt.",
  replace: "Drops the client's system prompt for this target.",
};

/** The auto profiles seeded by PRD §5.16. */
export const AUTO_TARGETS = ["auto/fast", "auto/coding", "auto/vision", "auto/reasoning"];

export interface PromptDraft {
  target_kind: PromptTargetKind;
  target: string;
  mode: PromptMode;
  text: string;
  enabled: boolean;
}

export const EMPTY_PROMPT: PromptDraft = {
  target_kind: "model",
  target: "",
  mode: "prepend",
  text: "",
  enabled: true,
};

export function draftFromPrompt(p: SystemPrompt): PromptDraft {
  return {
    target_kind: p.target_kind,
    target: p.target,
    mode: p.mode,
    text: p.text,
    enabled: p.enabled,
  };
}

export type PromptErrors = Partial<Record<"target" | "text", string>>;

export function promptErrors(d: PromptDraft): PromptErrors {
  const errors: PromptErrors = {};
  if (!d.target.trim())
    errors.target = `Enter the ${TARGET_KIND_LABEL[d.target_kind].toLowerCase()} this applies to.`;
  if (!d.text.trim()) errors.text = "Write the prompt text.";
  else if (d.text.length > PROMPT_MAX) errors.text = `Keep it under ${PROMPT_MAX} characters.`;
  return errors;
}

export function promptBody(d: PromptDraft): SystemPromptBody {
  return {
    target_kind: d.target_kind,
    target: d.target.trim(),
    mode: d.mode,
    text: d.text,
    enabled: d.enabled,
  };
}

/** The prompt in effect for a target; the list endpoint already filters, so take the first match. */
export function promptFor(
  list: SystemPrompt[],
  kind: PromptTargetKind,
  target: string,
): SystemPrompt | undefined {
  return list.find((p) => p.target_kind === kind && p.target === target);
}

export interface PromptSources {
  models: string[];
  combos: string[];
  providers: string[];
}

export function promptTargets(kind: PromptTargetKind, sources: PromptSources): string[] {
  switch (kind) {
    case "model":
      return sources.models;
    case "combo":
      return sources.combos;
    case "auto":
      return AUTO_TARGETS;
    case "provider":
      return sources.providers;
  }
}
