import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { AddProviderDialog } from "./AddProviderDialog";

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
  vi.unstubAllGlobals();
});

function jsonReply(status: number, body?: unknown) {
  return new Response(body === undefined ? null : JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

describe("AddProviderDialog", () => {
  it("runs Test connection without saving, displays discovered models, and submits unknown_models", async () => {
    let testBody: Record<string, unknown> | null = null;
    let createBody: Record<string, unknown> | null = null;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers/test-connection" && init?.method === "POST") {
          testBody = JSON.parse(String(init.body)) as Record<string, unknown>;
          return jsonReply(200, {
            ok: true,
            latency_ms: 410,
            models_found: 14,
            sample_models: ["nexa/coder-2", "nexa/coder-2-mini", "nexa/vision-1"],
            error: null,
          });
        }
        if (path === "/api/admin/providers" && init?.method === "POST") {
          createBody = JSON.parse(String(init.body)) as Record<string, unknown>;
          return jsonReply(201, { id: "nexa" });
        }
        return jsonReply(404);
      }),
    );

    const onClose = vi.fn();
    const qc = new QueryClient({
      defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
    });
    render(
      <QueryClientProvider client={qc}>
        <AddProviderDialog open onClose={onClose} />
      </QueryClientProvider>,
    );

    fireEvent.change(screen.getByLabelText("Display name"), { target: { value: "Nexa" } });
    fireEvent.change(screen.getByLabelText("Model prefix / slug"), { target: { value: "nexa" } });
    fireEvent.change(screen.getByLabelText("Base URL"), { target: { value: "https://api.nexa.dev/v1" } });
    fireEvent.change(screen.getByLabelText(/^API key/i), { target: { value: "sk-secret-123" } });
    fireEvent.click(screen.getByRole("tab", { name: "Strict 404" }));

    fireEvent.click(screen.getByRole("button", { name: /Test connection/i }));

    await waitFor(() => expect(screen.getByText(/Connected · 14 models discovered/i)).toBeTruthy());
    expect(screen.getByText(/nexa\/coder-2, nexa\/coder-2-mini, nexa\/vision-1 \+ 11 more/i)).toBeTruthy();
    expect(testBody).toMatchObject({ id: "nexa", unknown_models: "strict" });
    expect(createBody).toBeNull();
    expect(onClose).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Add provider" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(createBody).toMatchObject({ id: "nexa", unknown_models: "strict" });
  });

  it("closes at once when clean and asks before discarding typed values", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => jsonReply(404)),
    );
    const onClose = vi.fn();
    const qc = new QueryClient({
      defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
    });
    render(
      <QueryClientProvider client={qc}>
        <AddProviderDialog open onClose={onClose} />
      </QueryClientProvider>,
    );

    // Clean: Cancel closes immediately with no prompt.
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("heading", { name: "Discard changes?" })).toBeNull();
    onClose.mockClear();

    // Dirty: Cancel, Close, Escape and backdrop all ask first.
    const dialogEl = document.querySelector("dialog") as HTMLDialogElement;
    fireEvent.change(screen.getByLabelText("Display name"), { target: { value: "Nexa" } });
    for (const how of ["Cancel", "Close", "Escape", "backdrop"] as const) {
      if (how === "Escape") {
        fireEvent(dialogEl, new Event("cancel", { bubbles: true, cancelable: true }));
      } else if (how === "backdrop") {
        fireEvent.click(dialogEl);
      } else {
        fireEvent.click(screen.getByRole("button", { name: how }));
      }
      expect(await screen.findByRole("heading", { name: "Discard changes?" })).toBeTruthy();
      expect(onClose).not.toHaveBeenCalled();
      // Keep editing keeps the typed value.
      const cancelButtons = screen.getAllByRole("button", { name: "Cancel" });
      fireEvent.click(cancelButtons[cancelButtons.length - 1] as HTMLButtonElement);
      await waitFor(() => expect(screen.queryByRole("heading", { name: "Discard changes?" })).toBeNull());
      expect((screen.getByLabelText("Display name") as HTMLInputElement).value).toBe("Nexa");
      expect(onClose).not.toHaveBeenCalled();
    }

    // Confirm Discard closes.
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(await screen.findByRole("heading", { name: "Discard changes?" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Discard" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
  });
});
