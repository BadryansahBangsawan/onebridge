import { describe, expect, it } from "vitest";
import type { Account } from "../../lib/api";
import { forecastText, soonestEta } from "./forecast";

const NOW = 1_700_000_000_000;
const HOUR = 3_600_000;

function account(quota: Account["quota"]): Account {
  return {
    id: "a1",
    provider: "gemini",
    name: "a1",
    label: "",
    group: "",
    plan: "",
    priority: 0,
    status: "active",
    status_reason: "",
    quota,
    details: {},
    proxy_url_set: false,
    secret_hint: "",
    created_at_ms: 0,
  };
}

describe("forecastText", () => {
  it("rounds the remaining time to the unit a person thinks in", () => {
    expect(forecastText(NOW + 20_000, NOW)).toBe("any minute");
    expect(forecastText(NOW + 1_800_000, NOW)).toBe("30m");
    expect(forecastText(NOW + 3 * HOUR + 12 * 60_000, NOW)).toBe("3h");
    expect(forecastText(NOW + 50 * HOUR, NOW)).toBe("2d");
    expect(forecastText(NOW + 15 * 24 * HOUR, NOW)).toBe("2w");
  });

  it("treats a past projection as due now and a missing one as unknown", () => {
    expect(forecastText(NOW - 1, NOW)).toBe("any minute");
    expect(forecastText(undefined, NOW)).toBeNull();
  });
});

describe("soonestEta", () => {
  it("picks the bucket that runs out first", () => {
    const a = account([
      { bucket: "5h", remaining: 50, total: 100, eta_exhausted_ms: NOW + 2 * HOUR, synthetic: false },
      { bucket: "weekly", remaining: 10, total: 100, eta_exhausted_ms: NOW + 30 * 60_000, synthetic: false },
      { bucket: "credits", remaining: 3, synthetic: true },
    ]);
    expect(soonestEta(a)).toEqual({ bucket: "weekly", eta: NOW + 30 * 60_000 });
  });

  it("returns null when no bucket has a projection", () => {
    expect(soonestEta(account([{ bucket: "5h", remaining: 50, synthetic: false }]))).toBeNull();
  });
});
