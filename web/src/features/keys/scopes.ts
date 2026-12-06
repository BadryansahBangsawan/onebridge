import type { Scope } from "../../lib/api";

export function scopeLabel(s: Scope): string {
  switch (s.kind) {
    case "pool":
      return "Pool";
    case "group":
      return `Group ${s.ref}`;
    case "account":
      return `Account ${s.ref}`;
    case "mcp":
      return "MCP";
    case "mcp_admin":
      return "MCP admin";
  }
}

export interface ScopeForm {
  pool: boolean;
  mcp: boolean;
  mcpAdmin: boolean;
  groups: string;
}

/** Form → scopes. Groups are comma separated; blanks and duplicates are dropped. */
export function toScopes(f: ScopeForm): Scope[] {
  const out: Scope[] = [];
  if (f.pool) out.push({ kind: "pool" });
  const groups = new Set(
    f.groups
      .split(",")
      .map((g) => g.trim())
      .filter(Boolean),
  );
  for (const ref of groups) out.push({ kind: "group", ref });
  if (f.mcp) out.push({ kind: "mcp" });
  if (f.mcpAdmin) out.push({ kind: "mcp_admin" });
  return out;
}
