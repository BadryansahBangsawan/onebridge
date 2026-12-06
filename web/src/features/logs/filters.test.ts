import { describe, expect, it } from "vitest";
import type { RequestRow } from "../../lib/api";
import { hasFilters, matchesFilters, timelineOffset, toRequestFilters } from "./filters";

const row: RequestRow = {
  id: "req_1",
  ts_ms: 1,
  model: "gemini-2.5-pro",
  served_model: "gemini-2.5-pro-001",
  provider: "gemini",
  account_name: "work",
  key_name: "laptop",
  status: "error",
  error_code: "rate_limited",
  duration_ms: 1200,
  tokens: { in: 1, out: 2, cached: 0, reasoning: 0 },
  failovers: 1,
};

describe("log filters", () => {
  it("trims the search text and drops empty filters", () => {
    expect(toRequestFilters({ q: "  gemini ", provider: "", status: "" })).toEqual({
      q: "gemini",
      provider: undefined,
      status: undefined,
    });
    expect(toRequestFilters({ q: "  ", provider: "gemini", status: "ok" }, { limit: 50 })).toEqual({
      q: undefined,
      provider: "gemini",
      status: "ok",
      limit: 50,
    });
    expect(hasFilters({ q: " ", provider: "", status: "" })).toBe(false);
  });

  it("matches live rows against provider, status and text, case-insensitively", () => {
    expect(matchesFilters(row, { q: "", provider: "", status: "" })).toBe(true);
    expect(matchesFilters(row, { q: "RATE", provider: "", status: "" })).toBe(true);
    expect(matchesFilters(row, { q: "laptop", provider: "", status: "" })).toBe(true);
    expect(matchesFilters(row, { q: "", provider: "gemini", status: "" })).toBe(true);
    expect(matchesFilters(row, { q: "", provider: "freepi", status: "" })).toBe(false);
    expect(matchesFilters(row, { q: "", provider: "", status: "ok" })).toBe(false);
    expect(matchesFilters({ ...row, status: "ok" }, { q: "", provider: "", status: "ok" })).toBe(true);
    expect(matchesFilters({ ...row, status: "ok" }, { q: "", provider: "", status: "error" })).toBe(false);
    expect(matchesFilters(row, { q: "nope", provider: "", status: "" })).toBe(false);
  });
});

describe("timelineOffset", () => {
  const timeline = [
    {
      kind: "attempt",
      ts_ms: 1000,
      message: "a",
      provider: "free",
      account_id: null,
      account_name: null,
      code: null,
    },
    {
      kind: "commit",
      ts_ms: 3465,
      message: "c",
      provider: "free",
      account_id: null,
      account_name: null,
      code: null,
    },
    {
      kind: "done",
      ts_ms: 3549,
      message: "d",
      provider: "free",
      account_id: null,
      account_name: null,
      code: null,
    },
  ] as Parameters<typeof timelineOffset>[0];

  it("counts from the first entry, not from the request end", () => {
    expect(timeline.map((_, i) => timelineOffset(timeline, i))).toEqual([0, 2465, 2549]);
  });

  it("is zero for an empty timeline", () => {
    expect(timelineOffset([], 0)).toBe(0);
  });
});
