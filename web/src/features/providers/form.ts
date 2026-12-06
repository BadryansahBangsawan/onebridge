import type { NewProvider } from "../../lib/api";

export interface ProviderForm {
  id: string;
  display: string;
  base_url: string;
  auth: NewProvider["auth"];
  auth_header: string;
  secret: string;
  headers: string;
  model_source: NewProvider["model_source"];
  models: string;
}

export const EMPTY_PROVIDER_FORM: ProviderForm = {
  id: "",
  display: "",
  base_url: "",
  auth: "bearer",
  auth_header: "",
  secret: "",
  headers: "",
  model_source: "fetch",
  models: "",
};

export type ProviderField = keyof ProviderForm;
export type ProviderErrors = Partial<Record<ProviderField, string>>;

/** One `Name: value` per line; blank lines ignored. */
export function parseHeaderLines(text: string): { headers: Record<string, string>; errors: string[] } {
  const headers: Record<string, string> = {};
  const errors: string[] = [];
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (!line) continue;
    const at = line.indexOf(":");
    if (at <= 0 || !line.slice(0, at).trim()) {
      errors.push(`"${line}" is not Name: value`);
      continue;
    }
    headers[line.slice(0, at).trim()] = line.slice(at + 1).trim();
  }
  return { headers, errors };
}

export function validateProviderForm(f: ProviderForm): ProviderErrors {
  const errors: ProviderErrors = {};
  if (!f.id.trim()) errors.id = "Give the instance an id, e.g. nexa.";
  else if (!/^[a-z0-9][a-z0-9-]*$/.test(f.id.trim()))
    errors.id = "Use lowercase letters, digits and dashes only.";

  let url: URL | null = null;
  try {
    url = new URL(f.base_url.trim());
  } catch {
    url = null;
  }
  if (!f.base_url.trim()) errors.base_url = "Enter the upstream base URL.";
  else if (!url || (url.protocol !== "http:" && url.protocol !== "https:"))
    errors.base_url = "The URL must start with http:// or https://.";
  else if (url.username || url.password)
    errors.base_url = "Don't put credentials in the URL; use the secret field.";

  if (f.auth === "header" && !f.auth_header.trim())
    errors.auth_header = "Name the header that carries the key.";
  if (f.auth !== "none" && !f.secret.trim()) errors.secret = "Enter the API key.";
  if (parseHeaderLines(f.headers).errors.length > 0) errors.headers = "Use one Name: value per line.";
  if (f.model_source === "static" && modelList(f.models).length === 0)
    errors.models = "List at least one model id, one per line.";
  return errors;
}

export function modelList(text: string): string[] {
  return [
    ...new Set(
      text
        .split(/[\n,]/)
        .map((s) => s.trim())
        .filter(Boolean),
    ),
  ];
}

export function toNewProvider(f: ProviderForm): NewProvider {
  const { headers } = parseHeaderLines(f.headers);
  return {
    id: f.id.trim(),
    display: f.display.trim() || undefined,
    base_url: f.base_url.trim().replace(/\/+$/, ""),
    auth: f.auth,
    auth_header: f.auth === "header" ? f.auth_header.trim() : undefined,
    secret: f.auth === "none" ? undefined : f.secret.trim(),
    headers: Object.keys(headers).length > 0 ? headers : undefined,
    model_source: f.model_source,
    models: f.model_source === "static" ? modelList(f.models) : undefined,
  };
}
