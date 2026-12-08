import type { Alias, AliasKind, NewAlias } from "../../lib/api";

export interface AliasDraft {
  kind: AliasKind;
  provider: string;
  from: string;
  to: string;
}

export const EMPTY_ALIAS: AliasDraft = { kind: "model", provider: "", from: "", to: "" };

const ID = /^\S+$/;

export type AliasErrors = Partial<Record<"from" | "to", string>>;

/** Alias ids are single tokens: a space would silently become two prefixes. */
export function aliasErrors(d: AliasDraft): AliasErrors {
  const errors: AliasErrors = {};
  if (!d.from.trim()) errors.from = "Enter the id callers send.";
  else if (!ID.test(d.from.trim())) errors.from = "No spaces allowed.";
  if (!d.to.trim()) errors.to = "Enter what it resolves to.";
  else if (!ID.test(d.to.trim())) errors.to = "No spaces allowed.";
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
