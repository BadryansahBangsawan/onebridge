import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { CommandPalette } from "./CommandPalette";

const navigateMock = vi.fn();
vi.mock("@tanstack/react-router", () => ({
  useNavigate: () => navigateMock,
}));

beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function showModal() {
    this.setAttribute("open", "");
  };
  HTMLDialogElement.prototype.close = function close() {
    this.removeAttribute("open");
  };
});

afterEach(() => {
  cleanup();
  navigateMock.mockReset();
  vi.restoreAllMocks();
});

describe("CommandPalette", () => {
  it("supports ArrowDown/ArrowUp selection and Enter navigation, and resets query when closed", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(JSON.stringify([]), { status: 200, headers: { "content-type": "application/json" } }),
    );
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const onClose = vi.fn();

    const { rerender } = render(
      <QueryClientProvider client={qc}>
        <CommandPalette open onClose={onClose} />
      </QueryClientProvider>,
    );

    const input = screen.getByPlaceholderText(/Filter pages/i) as HTMLInputElement;
    await Promise.resolve();
    expect(document.activeElement).toBe(input);
    // Move selection from Overview (0) -> Logs (1) -> Usage (2) -> back to Logs (1)
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "ArrowUp" });
    fireEvent.keyDown(input, { key: "Enter" });

    expect(navigateMock).toHaveBeenCalledWith({ to: "/logs" });
    expect(onClose).toHaveBeenCalled();

    // Typing then closing via parent open=false resets query when reopened
    fireEvent.change(input, { target: { value: "settings" } });
    expect(input.value).toBe("settings");
    rerender(
      <QueryClientProvider client={qc}>
        <CommandPalette open={false} onClose={onClose} />
      </QueryClientProvider>,
    );
    rerender(
      <QueryClientProvider client={qc}>
        <CommandPalette open onClose={onClose} />
      </QueryClientProvider>,
    );
    expect((screen.getByPlaceholderText(/Filter pages/i) as HTMLInputElement).value).toBe("");
  });
});
