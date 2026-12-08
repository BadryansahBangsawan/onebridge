import { describe, expect, it } from "vitest";
import type { RequestRow } from "../../lib/api";
import { lifecycleSteps } from "./RequestDetail";

const row: RequestRow = {
  id: "req_1",
  ts_ms: 1_000,
  key_name: "laptop",
  model: "auto/fast",
  provider: "free",
  account_name: null,
  status: "ok",
  error_code: null,
  ttft_ms: 340,
  duration_ms: 1_180,
  tokens: { in: 12, out: 3 },
  failovers: 0,
} as RequestRow;

describe("lifecycleSteps", () => {
  it("shows only times the request row actually carries without a recorded timeline", () => {
    const offsets = lifecycleSteps(row, [])
      .map((s) => s.offset)
      .filter(Boolean);
    expect(offsets).toEqual(["+0 ms", "+340 ms", "+1.2 s"]);
  });

  it("does not claim an endpoint the row does not record", () => {
    const text = lifecycleSteps(row, [])
      .map((s) => s.subtitle)
      .join(" ");
    expect(text).not.toContain("/v1/");
  });

  it("formats v3 per-attempt timeline entries using offset_ms and model", () => {
    const steps = lifecycleSteps(row, [
      { ts_ms: 1000, offset_ms: 0, kind: "received", message: "Key omp-mac" },
      {
        ts_ms: 1212,
        offset_ms: 212,
        kind: "error",
        account_name: "acc4",
        model: "gemini/gemini-3.1-pro",
        code: "quota",
        message: "Upstream 429",
      },
      { ts_ms: 1940, offset_ms: 940, kind: "first_token", message: "SSE stream started" },
    ]);
    expect(steps.map((s) => s.offset)).toEqual(["+0 ms", "+212 ms", "+940 ms"]);
    expect(steps[1]?.title).toBe("acc4 failed");
    expect(steps[1]?.subtitle).toContain("gemini-3.1-pro");
    expect(steps[2]?.title).toBe("First token");
  });
});
