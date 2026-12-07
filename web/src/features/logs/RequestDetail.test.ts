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

describe("lifecycleSteps without a recorded timeline", () => {
  it("shows only times the request row actually carries", () => {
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
});
