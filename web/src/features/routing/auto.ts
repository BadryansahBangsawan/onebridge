import type { AutoProfile, AutoProfileBody, AutoProfileWeights } from "../../lib/api";

export interface AutoProfileForm {
  name: string;
  tools: boolean;
  vision: boolean;
  reasoning: boolean;
  min_context: string;
  allow: string;
  deny: string;
  wSuccess: string;
  wTtft: string;
  wBench: string;
}

export function emptyAutoForm(): AutoProfileForm {
  return {
    name: "",
    tools: false,
    vision: false,
    reasoning: false,
    min_context: "0",
    allow: "",
    deny: "",
    wSuccess: "0.5",
    wTtft: "0.3",
    wBench: "0.2",
  };
}

export function formFromProfile(p: AutoProfile): AutoProfileForm {
  return {
    name: p.name,
    tools: p.required.tools,
    vision: p.required.vision,
    reasoning: p.required.reasoning,
    min_context: String(p.required.min_context),
    allow: p.allow_providers.join(", "),
    deny: p.deny_providers.join(", "),
    wSuccess: String(p.weights.success),
    wTtft: String(p.weights.ttft),
    wBench: String(p.weights.bench),
  };
}

/** Comma separated provider ids, in order, without blanks or repeats. */
export function splitList(text: string): string[] {
  const out: string[] = [];
  for (const part of text.split(",")) {
    const p = part.trim();
    if (p && !out.includes(p)) out.push(p);
  }
  return out;
}

export type AutoProfileErrors = Partial<Record<keyof AutoProfileForm, string>>;

/** Profiles are stored under one namespace: a bare name means auto/<name>. */
export function canonicalAutoName(name: string): string {
  const trimmed = name.trim();
  return trimmed.startsWith("auto/") ? trimmed : `auto/${trimmed}`;
}

/**
 * Checks the editable fields. `existing` is every profile name on the server; `editing` is the
 * original name when the form changes an existing profile, so a profile may keep its own name.
 */
export function validateAutoForm(
  f: AutoProfileForm,
  existing: string[],
  editing?: string,
): AutoProfileErrors {
  const errors: AutoProfileErrors = {};
  const name = f.name.trim();
  if (!name) errors.name = "Give the profile a name, e.g. auto/fast.";
  else if (!/^[a-z0-9][a-z0-9/_-]*$/.test(name))
    errors.name = "Use lowercase letters, digits, dashes, underscores or slashes.";
  else if (
    (!editing || canonicalAutoName(name) !== canonicalAutoName(editing)) &&
    existing.some((existingName) => canonicalAutoName(existingName) === canonicalAutoName(name))
  )
    errors.name = "A profile with that name already exists.";

  const context = Number(f.min_context);
  if (!f.min_context.trim() || !Number.isInteger(context) || context < 0)
    errors.min_context = "Context must be a whole number of tokens.";

  const weights: [keyof AutoProfileForm, string][] = [
    ["wSuccess", f.wSuccess],
    ["wTtft", f.wTtft],
    ["wBench", f.wBench],
  ];
  let sum = 0;
  for (const [key, raw] of weights) {
    const n = Number(raw);
    if (!raw.trim() || !Number.isFinite(n) || n < 0) errors[key] = "Weight must be zero or more.";
    else sum += n;
    if (!raw.trim()) errors[key] = "Enter a weight, or 0 to ignore this signal.";
  }
  if (sum <= 0) errors.wSuccess = "At least one weight must be above zero.";
  return errors;
}

export function toAutoProfileBody(f: AutoProfileForm): AutoProfileBody {
  return {
    name: f.name.trim(),
    required: {
      tools: f.tools,
      vision: f.vision,
      reasoning: f.reasoning,
      min_context: Number(f.min_context),
    },
    allow_providers: splitList(f.allow),
    deny_providers: splitList(f.deny),
    weights: { success: Number(f.wSuccess), ttft: Number(f.wTtft), bench: Number(f.wBench) },
  };
}

/**
 * ob-router scores candidates on 0..sum(weights) (e.g. 0..2.7); normalize to 0..100 for display
 * while preserving already-scaled 0..100 scores.
 */
export function candidatePercent(score: number, weights: AutoProfileWeights): number {
  if (!Number.isFinite(score) || score <= 0) return 0;
  const total = Math.max(0, weights.success) + Math.max(0, weights.ttft) + Math.max(0, weights.bench);
  if (total > 0 && score <= total + 1e-6) return Math.max(0, Math.min(100, (score / total) * 100));
  return Math.max(0, Math.min(100, score));
}

/** Normalized integer weight shares (0–100) matching the edit dialog's display. */
export function weightShares(weights: AutoProfileWeights): { success: number; ttft: number; bench: number } {
  const s = Math.max(0, weights.success);
  const t = Math.max(0, weights.ttft);
  const b = Math.max(0, weights.bench);
  const total = s + t + b;
  if (total <= 0) return { success: 0, ttft: 0, bench: 0 };
  const success = Math.round((s / total) * 100);
  const ttft = Math.round((t / total) * 100);
  const bench = Math.max(0, 100 - success - ttft);
  return { success, ttft, bench };
}
