import { describe, expect, it } from "vitest";
import type { RequestRow } from "../../lib/api";
import { httpStatusChip } from "./RequestTable";

const base = {
  id: "r",
  ts_ms: 0,
  model: "m",
  duration_ms: 0,
  tokens: { in: 0, out: 0, cached: 0, reasoning: 0 },
  failovers: 0,
} as const;

describe("httpStatusChip", () => {
  it("shows the HTTP status the client actually got", () => {
    const row = { ...base, status: "error", error_code: "unknown_provider", http_status: 400 } as RequestRow;
    expect(httpStatusChip(row).label).toBe("400");
  });

  it("does not invent a code when the server did not send one", () => {
    const row = { ...base, status: "error", error_code: "unknown_provider" } as RequestRow;
    expect(httpStatusChip(row).label).toBe("unknown_provider");
  });

  it("tones a 429 as a warning", () => {
    const row = { ...base, status: "error", error_code: "rate_limited", http_status: 429 } as RequestRow;
    expect(httpStatusChip(row).cls).toContain("warn");
  });
});
