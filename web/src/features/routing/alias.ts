import type { Alias, AliasKind, AutoProfile, Combo, Model, NewAlias, Provider } from "../../lib/api";

export interface AliasDraft {
  kind: AliasKind;
  provider: string;
  from: string;
  to: string;
}

export const EMPTY_ALIAS: AliasDraft = { kind: "model", provider: "", from: "", to: "" };

const ID = /^\S+$/;

export type AliasErrors = Partial<Record<"from" | "to", string>>;

function aliasTarget(kind: AliasKind, to: string, provider?: string | null): string {
  const target = to.trim();
  const prov = provider?.trim();
  if (kind === "model" && !target.includes("/") && prov) return `${prov}/${target}`;
  return target;
}

function closesAliasLoop(draft: AliasDraft, existing: Alias[]): boolean {
  const from = draft.from.trim();
  const edges = new Map<string, string>();
  for (const a of existing) {
    if (a.kind !== draft.kind) continue;
    edges.set(a.from.trim(), aliasTarget(draft.kind, a.to, a.provider));
  }
  let current = aliasTarget(draft.kind, draft.to, draft.provider);
  const seen = new Set<string>();
  while (edges.has(current)) {
    if (seen.has(current)) return false;
    seen.add(current);
    current = edges.get(current) as string;
    if (current === from) return true;
  }
  return false;
}

/** Alias ids are single tokens: a space would silently become two prefixes. */
export function aliasErrors(d: AliasDraft, existing: Alias[] = []): AliasErrors {
  const errors: AliasErrors = {};
  if (!d.from.trim()) errors.from = "Enter the id callers send.";
  else if (!ID.test(d.from.trim())) errors.from = "No spaces allowed.";
  if (!d.to.trim()) errors.to = "Enter what it resolves to.";
  else if (!ID.test(d.to.trim())) errors.to = "No spaces allowed.";
  if (!errors.from && !errors.to) {
    const from = d.from.trim();
    const target = aliasTarget(d.kind, d.to, d.provider);
    if (from === d.to.trim() || target === from) {
      errors.to = "An alias cannot point to itself.";
    } else if (closesAliasLoop(d, existing)) {
      errors.to = "This alias would create a loop.";
    }
  }
  return errors;
}

export function aliasBody(d: AliasDraft): NewAlias {
  const body: NewAlias = { kind: d.kind, from: d.from.trim(), to: d.to.trim() };
  const provider = d.provider.trim();
  if (provider) body.provider = provider;
  return body;
}

/** Seed aliases ship with OneBridge (PRD §6.1); only user aliases can be deleted. */
export function canDeleteAlias(a: Alias): boolean {
  return a.source === "user";
}

export function aliasRoute(a: Alias): string {
  return `${a.from} → ${a.to}`;
}

export interface AliasCatalog {
  models: Pick<Model, "id" | "removed" | "gone">[];
  providers: Pick<Provider, "id">[];
  combos: Pick<Combo, "name">[];
  autoProfiles: Pick<AutoProfile, "name">[];
  aliases: Alias[];
}

/** Whether the alias target no longer resolves against the host catalog. */
export function aliasTargetGone(a: Alias, catalog: AliasCatalog): boolean {
  const to = a.to.trim();
  const target = a.kind === "model" ? aliasTarget("model", to, a.provider) : to;
  const special = (value: string) => {
    if (catalog.aliases.some((other) => other.id !== a.id && other.from.trim() === value)) return true;
    if (value.startsWith("combo:") && catalog.combos.some((c) => `combo:${c.name}` === value)) return true;
    return catalog.autoProfiles.some((p) => p.name === value);
  };
  if (special(target) || (target !== to && special(to))) return false;
  if (a.kind === "prefix") {
    return !catalog.providers.some((p) => p.id === to);
  }
  const [head, ...rest] = target.split("/");
  if (head && rest.length > 0) {
    const mapped = catalog.aliases.find((other) => other.kind === "prefix" && other.from.trim() === head);
    if (mapped) {
      const provider = mapped.to.trim();
      if (special(provider)) return false;
      const resolved = `${provider}/${rest.join("/")}`;
      return !catalog.models.some((m) => m.id === resolved && !m.removed && !m.gone);
    }
  }
  return !catalog.models.some((m) => m.id === target && !m.removed && !m.gone);
}
