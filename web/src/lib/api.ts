// Typed client for /api/admin. The one place that knows about auth, JSON and the error envelope.
// Shapes mirror ob-server's admin routes (PRD §6); swap for ts-rs generated types once ob-core exports them.

export type AuthMode = "loopback" | "session" | "bearer";

export interface Capabilities {
  browser_login: boolean;
  version: string;
  auth: AuthMode;
  /** OpenAI-compatible base URL for clients, e.g. http://127.0.0.1:20140/v1. */
  api_base: string;
}

export type Scope =
  | { kind: "pool" }
  | { kind: "group"; ref: string }
  | { kind: "account"; ref: string }
  | { kind: "mcp" }
  | { kind: "mcp_admin" };

export interface ApiKey {
  id: string;
  name: string;
  scopes: Scope[];
  created_at_ms: number;
  last_used_at_ms: number | null;
  revoked_at_ms: number | null;
}

export interface CreatedKey {
  key: ApiKey;
  token: string;
}

export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    readonly retryAfter: number | null = null,
  ) {
    super(message);
    this.name = "ApiError";
  }
}

export function isUnauthorized(err: unknown): boolean {
  return err instanceof ApiError && err.status === 401;
}

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const init: RequestInit = { method, credentials: "same-origin", headers: { accept: "application/json" } };
  if (body !== undefined) {
    init.headers = { accept: "application/json", "content-type": "application/json" };
    init.body = JSON.stringify(body);
  }
  let res: Response;
  try {
    res = await fetch(path, init);
  } catch {
    throw new ApiError(0, "network", "Can't reach OneBridge. Check that the service is running.");
  }
  if (res.status === 204) return undefined as T;
  const text = await res.text();
  let json: unknown;
  try {
    json = text ? JSON.parse(text) : undefined;
  } catch {
    json = undefined;
  }
  if (res.ok) return json as T;

  const retry = Number(res.headers.get("retry-after"));
  const envelope = (json as { error?: { message?: string; code?: string } } | undefined)?.error;
  throw new ApiError(
    res.status,
    envelope?.code ?? `http_${res.status}`,
    envelope?.message ?? `OneBridge answered ${res.status} ${res.statusText}`.trim(),
    Number.isFinite(retry) && retry > 0 ? retry : null,
  );
}

const enc = encodeURIComponent;

export const api = {
  capabilities: () => request<Capabilities>("GET", "/api/admin/capabilities"),
  login: (adminKey: string) => request<void>("POST", "/api/admin/session", { admin_key: adminKey }),
  logout: () => request<void>("DELETE", "/api/admin/session"),
  keys: {
    list: () => request<ApiKey[]>("GET", "/api/admin/keys"),
    create: (name: string, scopes: Scope[]) =>
      request<CreatedKey>("POST", "/api/admin/keys", { name, scopes }),
    revoke: (id: string) => request<void>("DELETE", `/api/admin/keys/${enc(id)}`),
  },
};
