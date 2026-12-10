import { ApiError } from "../../lib/api";
import { errorText } from "../../ui/States";
import type { ProviderV3 } from "./api";

export interface ProviderGroup {
  host: string;
  baseUrl: string;
  providers: ProviderV3[];
}

export type CustomProviderEntry =
  | { kind: "group"; key: string; host: string; baseUrl: string; providers: ProviderV3[] }
  | { kind: "single"; provider: ProviderV3 };

/** Normalizes an upstream base URL for grouping, ignoring trailing slashes. */
export function normalizeBaseUrl(raw: string | null | undefined): string | null {
  const trimmed = raw?.trim() ?? "";
  if (!trimmed) return null;
  try {
    const url = new URL(trimmed);
    const path = url.pathname.replace(/\/+$/, "");
    return `${url.protocol.toLowerCase()}//${url.host.toLowerCase()}${path}${url.search}`;
  } catch {
    return trimmed.replace(/\/+$/, "");
  }
}

export function hostOfUrl(raw: string): string {
  try {
    return new URL(raw).host || raw;
  } catch {
    return raw;
  }
}

export function firstHostLabel(raw: string): string {
  try {
    const host = new URL(raw).hostname;
    return host.split(".")[0] ?? "";
  } catch {
    const stripped = raw.replace(/^[a-z]+:\/\//i, "").split("/")[0] ?? "";
    const hostname = stripped.split(":")[0] ?? "";
    return hostname.split(".")[0] ?? "";
  }
}

function longestCommonPrefix(values: string[]): string {
  if (values.length === 0) return "";
  let prefix = values[0] ?? "";
  for (let i = 1; i < values.length; i++) {
    const current = values[i] ?? "";
    while (!current.startsWith(prefix) && prefix.length > 0) {
      prefix = prefix.slice(0, -1);
    }
    if (!prefix) return "";
  }
  return prefix;
}

/**
 * Computes the default target provider id: common prefix of source ids without trailing digits,
 * falling back to the first label of the host when that prefix is empty.
 */
export function defaultTargetId(sourceIds: string[], baseUrl: string): string {
  const stems = sourceIds.map((id) => id.trim().toLowerCase().replace(/\d+$/, ""));
  const common = longestCommonPrefix(stems)
    .replace(/\d+$/, "")
    .replace(/[-_]+$/, "")
    .replace(/[^a-z0-9-]+/g, "-")
    .replace(/^-+|-+$/g, "");
  if (common) return common;
  return firstHostLabel(baseUrl)
    .toLowerCase()
    .replace(/[^a-z0-9-]+/g, "-")
    .replace(/^-+|-+$/g, "");
}

/** Groups 2+ `openai-compat` providers that share a normalized `base_url`; singles stay ungrouped. */
export function groupCustomProviders(providers: ProviderV3[]): CustomProviderEntry[] {
  const buckets = new Map<string, ProviderV3[]>();
  for (const p of providers) {
    if (p.kind !== "openai-compat") continue;
    const key = normalizeBaseUrl(p.base_url);
    if (!key) continue;
    const list = buckets.get(key) ?? [];
    list.push(p);
    buckets.set(key, list);
  }

  const emittedGroups = new Set<string>();
  const entries: CustomProviderEntry[] = [];
  for (const p of providers) {
    if (p.kind === "openai-compat") {
      const key = normalizeBaseUrl(p.base_url);
      const members = key ? buckets.get(key) : undefined;
      if (key && members && members.length >= 2) {
        if (!emittedGroups.has(key)) {
          emittedGroups.add(key);
          const baseUrl = members[0]?.base_url?.trim() || key;
          entries.push({
            kind: "group",
            key,
            host: hostOfUrl(baseUrl),
            baseUrl,
            providers: members,
          });
        }
        continue;
      }
    }
    entries.push({ kind: "single", provider: p });
  }
  return entries;
}

export interface MergeFormErrors {
  id?: string;
  sources?: string;
}

export function validateMergeForm({
  id,
  selectedIds,
}: {
  id: string;
  selectedIds: string[];
}): MergeFormErrors {
  const errors: MergeFormErrors = {};
  const trimmed = id.trim();
  if (!trimmed) {
    errors.id = "Enter a target provider id.";
  } else if (!/^[a-z0-9][a-z0-9-]*$/.test(trimmed)) {
    errors.id = "Use lowercase letters, digits and dashes only.";
  }
  if (selectedIds.length < 2) {
    errors.sources = "Select at least 2 providers to merge.";
  }
  return errors;
}

export type MergeErrorField = "id" | "display" | "sources" | "form";

export function classifyMergeError(err: unknown): { field: MergeErrorField; message: string } {
  const message = errorText(err);
  if (err instanceof ApiError) {
    if (err.status === 409) {
      if (/\bsource|\bauth\b|base_url|\burl\b/i.test(message)) {
        return { field: "sources", message };
      }
      return { field: "id", message };
    }
    if (err.status === 400) {
      if (/source|at least 2|base_url|same auth|openai-compat/i.test(message)) {
        return { field: "sources", message };
      }
      if (/display/i.test(message)) {
        return { field: "display", message };
      }
      if (/\bid\b|prefix|slug|alias/i.test(message)) {
        return { field: "id", message };
      }
    }
  }
  return { field: "form", message };
}
