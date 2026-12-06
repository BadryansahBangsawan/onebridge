import { describe, expect, it } from "vitest";
import type { Overview } from "../../lib/api";
import { attentionTone, isQuiet, lastMinutes, requestsPerMinute, sparkValues } from "./derive";

const MIN = 60_000;
const now = 1_700_000_000_000; // arbitrary, not aligned to the minute

function overview(partial: Partial<Overview> = {}): Overview {
  return {
    today: { requests: 10, tokens: 100, error_rate: 0.1, ttft_p50_ms: 320 },
    per_minute: [],
    providers: [],
    attention: [],
    activity: [],
    ...partial,
  };
}

describe("overview derivation", () => {
  it("zero-fills the last 60 minutes and keeps the server buckets on their minute", () => {
    const end = Math.floor(now / MIN) * MIN;
    const points = lastMinutes(
      [
        { minute_ms: end, requests: 5, errors: 1 },
        { minute_ms: end - 2 * MIN, requests: 3, errors: 0 },
      ],
      now,
    );
    expect(points).toHaveLength(60);
    expect(points.at(-1)).toEqual({ minute_ms: end, requests: 5, errors: 1 });
    expect(points.at(-3)).toEqual({ minute_ms: end - 2 * MIN, requests: 3, errors: 0 });
    expect(points.at(-2)?.requests).toBe(0);
    expect(points[0]?.minute_ms).toBe(end - 59 * MIN);
  });

  it("reads the pulse card from the newest bucket", () => {
    const o = overview({
      per_minute: [
        { minute_ms: 1, requests: 2, errors: 0 },
        { minute_ms: 2, requests: 7, errors: 1 },
      ],
    });
    expect(requestsPerMinute(o)).toBe(7);
    expect(sparkValues(o)).toEqual([2, 7]);
    expect(requestsPerMinute(undefined)).toBe(0);
  });

  it("marks infrastructure alerts red and account alerts amber", () => {
    expect(attentionTone("provider_down")).toBe("bad");
    expect(attentionTone("backup_failed")).toBe("bad");
    expect(attentionTone("quota_low")).toBe("warn");
    expect(attentionTone("account_expired")).toBe("warn");
  });

  it("treats a host with no traffic and no alerts as quiet", () => {
    expect(isQuiet(overview({ today: { requests: 0, tokens: 0, error_rate: 0 } }))).toBe(true);
    expect(isQuiet(overview())).toBe(false);
    expect(isQuiet(undefined)).toBe(false);
  });
});
