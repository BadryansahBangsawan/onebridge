import { describe, expect, it } from "vitest";
import type { Account } from "../../lib/api";
import { EMPTY_VIEW, filterAccounts, paginate, providerCounts } from "./filter";

function acc(partial: Partial<Account> & Pick<Account, "id" | "name">): Account {
  return {
    provider: "gemini",
    label: "",
    group: "",
    plan: "pro",
    priority: 0,
    status: "active",
    status_reason: "",
    quota: [],
    details: {},
    proxy_url_set: false,
    secret_hint: "abcd",
    created_at_ms: 1,
    ...partial,
  };
}

const accounts = [
  acc({ id: "1", name: "Alice", provider: "gemini", priority: 3, details: { email: "alice@x.com" } }),
  acc({
    id: "2",
    name: "Bob",
    provider: "freepi",
    priority: 5,
    status: "cooling",
    details: { handle: "@bobby" },
  }),
  acc({ id: "3", name: "Carol", provider: "freepi", priority: 1, status: "paused", group: "work" }),
  acc({ id: "4", name: "Dave", provider: "commandcode", priority: 5, last_used_ms: 90 }),
];

describe("filterAccounts", () => {
  it("matches name, group, secret hint and public details", () => {
    expect(filterAccounts(accounts, { ...EMPTY_VIEW, search: "bobby" }).map((a) => a.id)).toEqual(["2"]);
    expect(filterAccounts(accounts, { ...EMPTY_VIEW, search: "WORK" }).map((a) => a.id)).toEqual(["3"]);
    expect(filterAccounts(accounts, { ...EMPTY_VIEW, search: "abcd" })).toHaveLength(4);
  });

  it("combines provider and status filters", () => {
    expect(
      filterAccounts(accounts, { ...EMPTY_VIEW, provider: "freepi", status: "paused" }).map((a) => a.id),
    ).toEqual(["3"]);
    expect(filterAccounts(accounts, { ...EMPTY_VIEW, provider: "gemini", status: "paused" })).toEqual([]);
  });

  it("sorts by priority, name, recency and status", () => {
    expect(filterAccounts(accounts, { ...EMPTY_VIEW, sort: "priority" }).map((a) => a.name)).toEqual([
      "Bob",
      "Dave",
      "Alice",
      "Carol",
    ]);
    expect(filterAccounts(accounts, { ...EMPTY_VIEW, sort: "name" }).map((a) => a.name)).toEqual([
      "Alice",
      "Bob",
      "Carol",
      "Dave",
    ]);
    expect(filterAccounts(accounts, { ...EMPTY_VIEW, sort: "recent" })[0]?.name).toBe("Dave");
    expect(filterAccounts(accounts, { ...EMPTY_VIEW, sort: "status" })[0]?.name).toBe("Alice");
  });

  it("does not mutate the caller's array", () => {
    const before = accounts.map((a) => a.id);
    filterAccounts(accounts, { ...EMPTY_VIEW, sort: "name" });
    expect(accounts.map((a) => a.id)).toEqual(before);
  });
});

describe("paginate", () => {
  const items = Array.from({ length: 50 }, (_, i) => i);

  it("caps a page at 24 and clamps the page number", () => {
    const p = paginate(items, 1);
    expect(p.items).toHaveLength(24);
    expect(p).toMatchObject({ page: 1, pages: 3, from: 1, to: 24, total: 50 });
    expect(paginate(items, 99)).toMatchObject({ page: 3, from: 49, to: 50 });
    expect(paginate(items, 0).page).toBe(1);
  });

  it("reports an empty page without a range", () => {
    expect(paginate([], 4)).toMatchObject({ page: 1, pages: 1, from: 0, to: 0, total: 0 });
  });
});

describe("providerCounts", () => {
  it("counts accounts per provider, busiest first", () => {
    expect(providerCounts(accounts)).toEqual([
      { provider: "freepi", count: 2 },
      { provider: "commandcode", count: 1 },
      { provider: "gemini", count: 1 },
    ]);
  });
});
