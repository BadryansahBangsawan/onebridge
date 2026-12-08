import { describe, expect, it } from "vitest";
import type { RequestRow } from "../../lib/api";
import {
  DEFAULT_LOG_SEARCH,
  extraFilterCount,
  hasFilters,
  matchesFilters,
  parseLogSearchParams,
  serializeLogSearchParams,
  timelineOffset,
  toRequestFilters,
} from "./filters";

const row: RequestRow = {
  id: "req_1",
  ts_ms: 1,
  model: "gemini-2.5-pro",
  served_model: "gemini-2.5-pro-001",
  provider: "gemini",
  account_id: "acc-1",
  account_name: "work",
  key_id: "key-1",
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
    expect(
      toRequestFilters({ q: "  ", provider: "gemini", status: "ok", failovers_only: true }, { limit: 50 }),
    ).toEqual({
      q: undefined,
      provider: "gemini",
      status: "ok",
      failovers_only: true,
      limit: 50,
    });
    expect(hasFilters({ q: " ", provider: "", status: "" })).toBe(false);
    expect(hasFilters({ q: "", provider: "", status: "", failovers_only: true })).toBe(true);
  });

  it("matches live rows against provider, status, failovers_only and text, case-insensitively", () => {
    expect(matchesFilters(row, { q: "", provider: "", status: "" })).toBe(true);
    expect(matchesFilters(row, { q: "RATE", provider: "", status: "" })).toBe(true);
    expect(matchesFilters(row, { q: "laptop", provider: "", status: "" })).toBe(true);
    expect(matchesFilters(row, { q: "", provider: "gemini", status: "" })).toBe(true);
    expect(matchesFilters(row, { q: "", provider: "freepi", status: "" })).toBe(false);
    expect(matchesFilters(row, { q: "", provider: "", status: "ok" })).toBe(false);
    expect(matchesFilters({ ...row, status: "ok" }, { q: "", provider: "", status: "ok" })).toBe(true);
    expect(matchesFilters({ ...row, status: "ok" }, { q: "", provider: "", status: "error" })).toBe(false);
    expect(matchesFilters(row, { q: "nope", provider: "", status: "" })).toBe(false);
    expect(matchesFilters(row, { q: "", provider: "", status: "", account_id: "acc-1" })).toBe(true);
    expect(matchesFilters(row, { q: "", provider: "", status: "", account_id: "acc-2" })).toBe(false);
    expect(matchesFilters(row, { q: "", provider: "", status: "", key_id: "key-1" })).toBe(true);
    expect(matchesFilters(row, { q: "", provider: "", status: "", key_id: "key-2" })).toBe(false);
    expect(matchesFilters(row, { q: "", provider: "", status: "", error_code: "rate_limited" })).toBe(true);
    expect(matchesFilters(row, { q: "", provider: "", status: "", error_code: "ads_required" })).toBe(false);
    expect(matchesFilters(row, { q: "", provider: "", status: "", failovers_only: true })).toBe(true);
    expect(
      matchesFilters({ ...row, failovers: 0 }, { q: "", provider: "", status: "", failovers_only: true }),
    ).toBe(false);
  });

  it("round-trips filters, failovers_only and custom date range through URL search params", () => {
    expect(parseLogSearchParams("")).toEqual(DEFAULT_LOG_SEARCH);
    const params = serializeLogSearchParams({
      q: "gemini",
      provider: "gemini",
      status: "error",
      account_id: "acc-1",
      key_id: "key-1",
      error_code: "rate_limited",
      failovers_only: true,
      range: "custom",
      since_ms: 1733500000000,
      until_ms: 1733586400000,
    });
    expect(params.toString()).toBe(
      "q=gemini&provider=gemini&status=error&account_id=acc-1&key_id=key-1&error_code=rate_limited&failovers_only=true&range=custom&since=1733500000000&until=1733586400000",
    );
    expect(parseLogSearchParams(params)).toEqual({
      q: "gemini",
      provider: "gemini",
      status: "error",
      account_id: "acc-1",
      key_id: "key-1",
      error_code: "rate_limited",
      failovers_only: true,
      range: "custom",
      since_ms: 1733500000000,
      until_ms: 1733586400000,
    });
    expect(serializeLogSearchParams(DEFAULT_LOG_SEARCH).toString()).toBe("");
    expect(extraFilterCount(DEFAULT_LOG_SEARCH)).toBe(0);
    expect(extraFilterCount({ ...DEFAULT_LOG_SEARCH, error_code: "quota", range: "all" })).toBe(2);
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

  it("prefers explicit offset_ms from v3 server entries when present", () => {
    const withOffsets = [
      { ...timeline[0], offset_ms: 0 },
      { ...timeline[1], offset_ms: 212 },
      { ...timeline[2], offset_ms: 940 },
    ] as Parameters<typeof timelineOffset>[0];
    expect(withOffsets.map((_, i) => timelineOffset(withOffsets, i))).toEqual([0, 212, 940]);
  });

  it("is zero for an empty timeline", () => {
    expect(timelineOffset([], 0)).toBe(0);
  });
});
