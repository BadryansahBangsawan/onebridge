import { describe, expect, it } from "vitest";
import {
  areaGeometry,
  compact,
  formatPercent,
  heatLevel,
  requestLabel,
  requestTone,
  safeShare,
  successTone,
  totalTokens,
} from "./observe";

describe("observe", () => {
  it("compacts large counts but keeps small ones exact", () => {
    expect(compact(0)).toBe("0");
    expect(compact(999)).toBe("999");
    expect(compact(1234)).toBe("1.2K");
    expect(compact(1_234_567)).toBe("1.2M");
  });

  it("formats error rates with one decimal under 10%", () => {
    expect(formatPercent(0)).toBe("0%");
    expect(formatPercent(0.024)).toBe("2.4%");
    expect(formatPercent(0.12)).toBe("12%");
    expect(formatPercent(Number.NaN)).toBe("—");
  });

  it("counts tokens without double-counting cache hits", () => {
    expect(totalTokens({ in: 100, out: 50, cached: 40, reasoning: 10 })).toBe(160);
  });

  it("maps request status to a label and tone", () => {
    expect(requestLabel({ status: "ok", error_code: null })).toBe("OK");
    expect(requestLabel({ status: "error", error_code: "quota_exhausted" })).toBe("quota_exhausted");
    expect(requestLabel({ status: "error", error_code: null })).toBe("Error");
    expect(requestTone({ status: "ok" })).toBe("ok");
    expect(requestTone({ status: "error" })).toBe("bad");
  });

  it("buckets heatmap cells by share of the busiest day", () => {
    expect(heatLevel(0, 100)).toBe(0);
    expect(heatLevel(100, 0)).toBe(0);
    expect(heatLevel(10, 100)).toBe(1);
    expect(heatLevel(40, 100)).toBe(2);
    expect(heatLevel(60, 100)).toBe(3);
    expect(heatLevel(90, 100)).toBe(4);
  });

  it("scales an area chart inside its box and keeps every point between 0 and the top inset", () => {
    const g = areaGeometry([0, 5, 10], 200, 100, 4);
    expect(g.points).toHaveLength(3);
    expect(g.points[0]).toEqual({ x: 0, y: 96 });
    expect(g.points[2]?.x).toBe(200);
    expect(g.points[2]?.y).toBe(4);
    expect(g.area.endsWith("Z")).toBe(true);
    expect(areaGeometry([], 200, 100)).toEqual({ line: "", area: "", points: [] });
  });

  it("gives a non-zero provider share a visible sliver", () => {
    expect(safeShare(0, 0)).toBe(0);
    expect(safeShare(1, 100_000)).toBe(0.5);
    expect(safeShare(25, 100)).toBe(25);
  });
});

describe("successTone", () => {
  it("is green only for a healthy rate and neutral without one", () => {
    expect(successTone(1)).toBe("text-ok");
    expect(successTone(0.95)).toBe("text-ok");
    expect(successTone(0.8)).toBe("text-warn");
    expect(successTone(0.446)).toBe("text-bad");
    expect(successTone(0)).toBe("text-bad");
    expect(successTone(Number.NaN)).toBe("text-fg");
    expect(successTone(null)).toBe("text-fg");
  });
});
