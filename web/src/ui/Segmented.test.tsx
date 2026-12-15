import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useState } from "react";
import { afterEach, describe, expect, it } from "vitest";
import { Segmented } from "./Segmented";

const OPTIONS = [
  { value: "a", label: "Alpha" },
  { value: "b", label: "Beta" },
  { value: "c", label: "Gamma" },
];

function Harness({ options = OPTIONS }: { options?: typeof OPTIONS }) {
  const [value, setValue] = useState("a");
  return <Segmented options={options} value={value} onChange={setValue} ariaLabel="Sections" />;
}

afterEach(() => {
  cleanup();
});

describe("Segmented", () => {
  it("supports ArrowLeft, ArrowRight, Home and End with one tab stop", () => {
    render(<Harness />);
    const tabs = screen.getAllByRole("tab");
    expect(tabs.map((tab) => tab.tabIndex)).toEqual([0, -1, -1]);
    expect(tabs[0]?.getAttribute("aria-selected")).toBe("true");

    tabs[0]?.focus();
    fireEvent.keyDown(tabs[0] as HTMLElement, { key: "ArrowRight" });
    expect(screen.getAllByRole("tab")[1]?.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(screen.getAllByRole("tab")[1]);
    expect(screen.getAllByRole("tab").map((tab) => tab.tabIndex)).toEqual([-1, 0, -1]);

    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "End" });
    expect(screen.getAllByRole("tab")[2]?.getAttribute("aria-selected")).toBe("true");
    expect(screen.getAllByRole("tab").map((tab) => tab.tabIndex)).toEqual([-1, -1, 0]);

    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "Home" });
    expect(screen.getAllByRole("tab")[0]?.getAttribute("aria-selected")).toBe("true");

    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "ArrowLeft" });
    expect(screen.getAllByRole("tab")[2]?.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(screen.getAllByRole("tab")[2]);
  });

  it("uses a 44 px touch height on phones and restores the desktop height", () => {
    const { rerender } = render(
      <Segmented options={OPTIONS} value="a" onChange={() => {}} ariaLabel="Sections" />,
    );
    for (const tab of screen.getAllByRole("tab")) {
      expect(tab.className).toContain("h-11");
      expect(tab.className).toContain("lg:h-[30px]");
    }
    rerender(<Segmented options={OPTIONS} value="a" onChange={() => {}} ariaLabel="Sections" fullWidth />);
    for (const tab of screen.getAllByRole("tab")) {
      expect(tab.className).toContain("h-11");
      expect(tab.className).toContain("lg:h-[34px]");
    }
    rerender(<Segmented options={OPTIONS} value="a" onChange={() => {}} ariaLabel="Sections" size="sm" />);
    for (const tab of screen.getAllByRole("tab")) {
      expect(tab.className).toContain("h-11");
      expect(tab.className).toContain("lg:h-6");
    }
  });

  it("shows an edge cue only when the tab strip overflows", async () => {
    const scrollWidth = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollWidth");
    const clientWidth = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientWidth");
    Object.defineProperty(HTMLElement.prototype, "scrollWidth", { configurable: true, get: () => 464 });
    Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, get: () => 356 });
    try {
      const { container } = render(<Harness />);
      await waitFor(() => {
        expect(container.querySelector('[data-overflow="right"]')).toBeTruthy();
      });
    } finally {
      if (scrollWidth) Object.defineProperty(HTMLElement.prototype, "scrollWidth", scrollWidth);
      else Reflect.deleteProperty(HTMLElement.prototype, "scrollWidth");
      if (clientWidth) Object.defineProperty(HTMLElement.prototype, "clientWidth", clientWidth);
      else Reflect.deleteProperty(HTMLElement.prototype, "clientWidth");
    }

    const { container } = render(<Harness />);
    expect(container.querySelector('[data-overflow="right"]')).toBeNull();
  });
});
