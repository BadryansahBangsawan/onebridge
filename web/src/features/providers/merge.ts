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

const TWO_PART_SLDS = new Set([
  "co",
  "com",
  "net",
  "org",
  "gov",
  "edu",
  "ac",
  "or",
  "go",
  "sch",
  "mil",
  "ne",
  "gr",
]);

function hostnameOf(raw: string): string {
  try {
    return new URL(raw).hostname;
  } catch {
    const stripped = raw.replace(/^[a-z]+:\/\//i, "").split("/")[0] ?? "";
    if (stripped.startsWith("[")) {
      const end = stripped.indexOf("]");
      return end >= 0 ? stripped.slice(0, end + 1) : stripped;
    }
    return stripped.split(":")[0] ?? "";
  }
}

function isIpOrLocalhost(hostname: string): boolean {
  const lower = hostname.toLowerCase();
  if (!lower) return true;
  if (lower === "localhost" || lower.endsWith(".localhost")) return true;
  if (/^\d{1,3}(\.\d{1,3}){3}$/.test(lower)) return true;
  if (lower.includes(":") || lower.startsWith("[")) return true;
  return false;
}

/** Label immediately before the public suffix (e.g. `inference.freepi.ai` → `freepi`), or `null` for IPs/localhost. */
export function registrableLabel(raw: string): string | null {
  const hostname = hostnameOf(raw);
  if (isIpOrLocalhost(hostname)) return null;
  const labels = hostname.split(".").filter(Boolean);
  if (labels.length === 0) return null;
  if (labels.length === 1) return labels[0] ?? null;
  const tld = (labels[labels.length - 1] ?? "").toLowerCase();
  const sld = (labels[labels.length - 2] ?? "").toLowerCase();
  if (labels.length >= 3 && tld.length === 2 && TWO_PART_SLDS.has(sld)) {
    return labels[labels.length - 3] ?? null;
  }
  return labels[labels.length - 2] ?? null;
}

function firstHostLabel(raw: string): string {
  const hostname = hostnameOf(raw);
  return hostname.split(".")[0] ?? "";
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
 * falling back to the registrable host label when that prefix is empty.
 */
export function defaultTargetId(sourceIds: string[], baseUrl: string): string {
  const stems = sourceIds.map((id) => id.trim().toLowerCase().replace(/\d+$/, ""));
  const common = longestCommonPrefix(stems)
    .replace(/\d+$/, "")
    .replace(/[-_]+$/, "")
    .replace(/[^a-z0-9-]+/g, "-")
    .replace(/^-+|-+$/g, "");
  if (common) return common;
  return (registrableLabel(baseUrl) ?? firstHostLabel(baseUrl))
    .toLowerCase()
    .replace(/[^a-z0-9-]+/g, "-")
    .replace(/^-+|-+$/g, "");
}

/** Label before the public suffix for domain hosts, or the target id for IP addresses and localhost. */
export function defaultDisplayName(baseUrl: string, targetId: string): string {
  return registrableLabel(baseUrl) || targetId;
}

/**
 * Computes initial target id and display name for a merge group.
 * If a source already holds accounts (`accounts_total > 0`), default to that merged provider's id and display.
 */
export function defaultMergeDefaults(
  providers: ProviderV3[],
  baseUrl: string,
): { id: string; display: string } {
  let existingMerged: ProviderV3 | null = null;
  for (const p of providers) {
    if (p.accounts_total > 0 && (!existingMerged || p.accounts_total > existingMerged.accounts_total)) {
      existingMerged = p;
    }
  }
  if (existingMerged) {
    return {
      id: existingMerged.id,
      display: existingMerged.display || existingMerged.id,
    };
  }
  const id = defaultTargetId(
    providers.map((p) => p.id),
    baseUrl,
  );
  return { id, display: defaultDisplayName(baseUrl, id) };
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
