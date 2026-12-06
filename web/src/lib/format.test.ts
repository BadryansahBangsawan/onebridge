import { describe, expect, it } from "vitest";
import { formatAgo } from "./format";

describe("formatAgo", () => {
  const now = Date.UTC(2026, 11, 7, 12);
  it("picks the largest unit that fits", () => {
    expect(formatAgo(now - 30_000, now)).toMatch(/30 seconds ago/);
    expect(formatAgo(now - 5 * 60_000, now)).toMatch(/5 minutes ago/);
    expect(formatAgo(now - 3 * 3_600_000, now)).toMatch(/3 hours ago/);
    expect(formatAgo(now - 86_400_000, now)).toMatch(/yesterday/);
  });
});
