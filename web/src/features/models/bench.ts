import type { BenchSettings } from "../../lib/api";
import type { Tone } from "../../ui/Pill";

export interface BenchBudgetForm {
  hour: string;
  /** Provider id → the input text, so a half-typed value survives until save. */
  budgets: Record<string, string>;
}

/** PRD §5.16 default: 20 requests a night per provider. */
const DEFAULT_BUDGET = 20;

export function benchForm(settings: BenchSettings | undefined, providers: string[]): BenchBudgetForm {
  const stored = settings?.nightly_budget ?? {};
  const ids = [...providers];
  for (const id of Object.keys(stored)) if (!ids.includes(id)) ids.push(id);
  const budgets: Record<string, string> = {};
  for (const id of ids) budgets[id] = String(stored[id] ?? DEFAULT_BUDGET);
  return { hour: settings?.hour ?? "02:00", budgets };
}

/** Adds newly loaded registry providers without overwriting any budget the user already edited. */
export function mergeBenchProviders(
  current: BenchBudgetForm,
  settings: BenchSettings | undefined,
  providers: string[],
): BenchBudgetForm {
  const stored = settings?.nightly_budget ?? {};
  let changed = false;
  const budgets = { ...current.budgets };
  for (const id of providers) {
    if (!(id in budgets)) {
      budgets[id] = String(stored[id] ?? DEFAULT_BUDGET);
      changed = true;
    }
  }
  return changed ? { ...current, budgets } : current;
}

export type BenchParse = { value: BenchSettings } | { error: string };

export function parseBenchForm(f: BenchBudgetForm): BenchParse {
  if (!/^([01]\d|2[0-3]):[0-5]\d$/.test(f.hour))
    return { error: "Pick a start time between 00:00 and 23:59." };
  const nightly_budget: Record<string, number> = {};
  for (const [id, raw] of Object.entries(f.budgets)) {
    const text = raw.trim();
    if (!/^\d+$/.test(text)) return { error: `The ${id} budget must be a whole number, 0 or more.` };
    nightly_budget[id] = Number(text);
  }
  return { value: { nightly_budget, hour: f.hour } };
}

export function scoreTone(score: number | null | undefined): Tone {
  if (score === null || score === undefined || !Number.isFinite(score)) return "neutral";
  if (score >= 80) return "ok";
  if (score >= 60) return "warn";
  return "bad";
}
