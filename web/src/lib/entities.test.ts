import { describe, expect, it } from "vitest";
import type { Account } from "./api";
import { accountTitle } from "./entities";

function account(patch: Partial<Account>): Account {
  return {
    id: "acc_1",
    provider: "freecode",
    name: "work@example.com",
    label: "",
    group: "",
    plan: "",
    priority: 0,
    status: "active",
    status_reason: "",
    quota: [],
    details: {},
    proxy_url_set: false,
    secret_hint: "abcd",
    created_at_ms: 0,
    ...patch,
  };
}

describe("accountTitle", () => {
  it("prefers the label, then the name", () => {
    expect(accountTitle(account({ label: "Work" }))).toBe("Work");
    expect(accountTitle(account({}))).toBe("work@example.com");
  });

  it("shortens a bare upstream id to the provider and its first block", () => {
    expect(accountTitle(account({ name: "483d79f4-3047-47e6-a3ba-87398a718dfd" }))).toBe("FreeCode 483d79f4");
  });
});
