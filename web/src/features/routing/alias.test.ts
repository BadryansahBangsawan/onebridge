import { describe, expect, it } from "vitest";
import type { Alias } from "../../lib/api";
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
