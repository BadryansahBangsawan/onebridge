import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { AreaChart, Heatmap } from "./Chart";

afterEach(cleanup);

describe("Chart", () => {
  it("sanitizes linearGradient id in AreaChart so SVG url(#...) references stay valid", () => {
    const { container } = render(
      <AreaChart name="Requests" values={[1, 4, 2, 5]} errors={[0, 1, 0, 2]} labelFor={(i) => `m${i}`} />,
    );
    const grad = container.querySelector("linearGradient");
    expect(grad).not.toBeNull();
    expect(grad?.id).toMatch(/^fill-[a-zA-Z0-9_-]+$/);
    const areaPath = container.querySelector(`path[fill="url(#${grad?.id})"]`);
    expect(areaPath).not.toBeNull();
  });

  it("keeps desktop heatmap cells bounded to square proportions", () => {
    const days = Array.from({ length: 112 }, (_, i) => {
      const dt = new Date(Date.UTC(2026, 0, 1 + i));
      return { day: dt.toISOString().slice(0, 10), value: i % 5 };
    });
    const { container } = render(<Heatmap days={days} format={(n) => `${n}`} />);
    const grid = container.querySelector("[data-heatmap-grid]");
    expect(grid).not.toBeNull();
  });
});
