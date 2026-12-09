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

  it("gives the codes bbserver logs most a short readable reason", () => {
    // Live 2026-12-09: the narrow column showed "no_a…" and "upst…" for these.
    const reason = (error_code: string) =>
      httpStatusChip({ ...base, status: "error", error_code, http_status: 502 } as RequestRow).reason;
    expect(reason("no_active_account")).toBe("no account");
    expect(reason("account_cooling")).toBe("cooling");
    expect(reason("upstream_error_reply")).toBe("upstr");
    expect(reason("upstream_empty_stream")).toBe("empty");
    expect(reason("upstream_first_byte_timeout")).toBe("timeout");
    expect(reason("model_not_found")).toBe("no model");
  });

  it("tones a 429 as a warning", () => {
    const row = { ...base, status: "error", error_code: "rate_limited", http_status: 429 } as RequestRow;
    expect(httpStatusChip(row).cls).toContain("warn");
  });
});
