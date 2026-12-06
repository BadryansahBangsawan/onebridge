import { describe, expect, it } from "vitest";
import { scopeLabel, toScopes } from "./scopes";

describe("toScopes", () => {
  it("builds scopes in a stable order and cleans group names", () => {
    expect(toScopes({ pool: true, mcp: false, mcpAdmin: true, groups: " work, ,home,work " })).toEqual([
      { kind: "pool" },
      { kind: "group", ref: "work" },
      { kind: "group", ref: "home" },
      { kind: "mcp_admin" },
    ]);
  });
  it("is empty when nothing is chosen", () => {
    expect(toScopes({ pool: false, mcp: false, mcpAdmin: false, groups: "  " })).toEqual([]);
  });
  it("labels every scope", () => {
    expect(scopeLabel({ kind: "group", ref: "w" })).toBe("Group w");
    expect(scopeLabel({ kind: "mcp_admin" })).toBe("MCP admin");
  });
});
