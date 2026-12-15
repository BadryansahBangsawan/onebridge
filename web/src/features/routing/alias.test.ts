import { describe, expect, it } from "vitest";
import type { Alias, AliasKind } from "../../lib/api";
import { aliasBody, aliasErrors, canDeleteAlias, EMPTY_ALIAS } from "./alias";

describe("aliasErrors", () => {
  it("requires both ids", () => {
    expect(aliasErrors(EMPTY_ALIAS)).toEqual({
      from: "Enter the id callers send.",
      to: "Enter what it resolves to.",
    });
  });

  it("refuses whitespace so one field cannot become two tokens", () => {
    expect(aliasErrors({ ...EMPTY_ALIAS, from: "fp/ x", to: "freepi/x" }).from).toBe("No spaces allowed.");
    expect(aliasErrors({ ...EMPTY_ALIAS, from: "fp/", to: "free pi" }).to).toBe("No spaces allowed.");
  });

  it("accepts a prefixed id and trims it", () => {
    expect(aliasErrors({ kind: "model", provider: "", from: " fp/x ", to: " freepi/x " })).toEqual({});
  });

  it("refuses a model or prefix alias that points to itself", () => {
    expect(
      aliasErrors({ kind: "model", provider: "", from: "acme/alpha-chat", to: "acme/alpha-chat" }).to,
    ).toMatch(/itself/i);
    expect(aliasErrors({ kind: "prefix", provider: "", from: "auditx/", to: "auditx/" }).to).toMatch(
      /itself/i,
    );
  });

  it("refuses a chain that closes a circle through existing aliases of the same kind", () => {
    const alias = (kind: AliasKind, from: string, to: string, provider: string | null = null): Alias => ({
      id: `${from}-${to}`,
      kind,
      provider,
      from,
      to,
      source: "user",
    });
    const chain = [alias("model", "b", "c"), alias("model", "c", "a")];
    expect(aliasErrors({ kind: "model", provider: "", from: "a", to: "b" }, chain).to).toMatch(/loop/i);
    // Aliases of another kind do not close a model alias loop.
    const prefixChain = [alias("prefix", "b", "c"), alias("prefix", "c", "a")];
    expect(aliasErrors({ kind: "model", provider: "", from: "a", to: "b" }, prefixChain)).toEqual({});
    // An open chain still saves.
    expect(
      aliasErrors({ kind: "model", provider: "", from: "a", to: "b" }, [alias("model", "b", "c")]),
    ).toEqual({});
  });

  it("follows provider-qualified model targets when looking for a loop", () => {
    const alias = (kind: AliasKind, from: string, to: string, provider: string | null = null): Alias => ({
      id: `${from}-${to}`,
      kind,
      provider,
      from,
      to,
      source: "user",
    });
    const chain = [alias("model", "x", "y", "fake"), alias("model", "fake/y", "z")];
    expect(aliasErrors({ kind: "model", provider: "", from: "z", to: "x" }, chain).to).toMatch(/loop/i);
  });
});

describe("aliasBody", () => {
  it("sends no provider field when it is blank", () => {
    expect(aliasBody({ kind: "model", provider: "", from: "fp/x", to: "freepi/x" })).toEqual({
      kind: "model",
      from: "fp/x",
      to: "freepi/x",
    });
  });

  it("keeps a provider for a prefix alias", () => {
    expect(aliasBody({ kind: "prefix", provider: " gemini ", from: "gsb/", to: "gemini" })).toEqual({
      kind: "prefix",
      provider: "gemini",
      from: "gsb/",
      to: "gemini",
    });
  });
});

describe("aliases", () => {
  const alias = (source: Alias["source"]): Alias => ({
    id: "1",
    kind: "model",
    provider: null,
    from: "a",
    to: "b",
    source,
  });
  it("only user aliases are deletable", () => {
    expect(canDeleteAlias(alias("user"))).toBe(true);
    expect(canDeleteAlias(alias("seed"))).toBe(false);
  });
});
