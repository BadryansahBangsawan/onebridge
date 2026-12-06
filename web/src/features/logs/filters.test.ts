import { describe, expect, it } from "vitest";
import type { RequestRow } from "../../lib/api";
import { hasFilters, matchesFilters, toRequestFilters } from "./filters";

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
