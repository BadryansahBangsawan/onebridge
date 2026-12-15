import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { Provider } from "../../lib/api";
import { ProviderSettingsDialog } from "./ProviderSettingsDialog";

beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function showModal() {
    this.setAttribute("open", "");
  };
  HTMLDialogElement.prototype.close = function close() {
    this.removeAttribute("open");
  };
  if (!URL.createObjectURL) {
    URL.createObjectURL = vi.fn(() => "blob:mock-avatar");
  }
  if (!URL.revokeObjectURL) {
    URL.revokeObjectURL = vi.fn();
  }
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

function makeProvider(overrides: Partial<Provider> & { id: string }): Provider {
  return {
    kind: overrides.id,
    display: overrides.id,
    enabled: true,
    health: "healthy",
    accounts_ready: 1,
    accounts_total: 1,
    models: 4,
    endpoint: `/p/${overrides.id}/v1`,
    strategy: "rotate",
    gates: { rpm: 24, concurrency: 2, queue_wait_ms: 30000, min_interval_ms: 0 },
    settings: {},
    removable: false,
    profile: { avatar: "letter", color: null, image_url: null },
    ...overrides,
  };
}

function renderDialog(provider: Provider | null, onClose = vi.fn()) {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  const view = render(
    <QueryClientProvider client={qc}>
      <ProviderSettingsDialog provider={provider} onClose={onClose} />
    </QueryClientProvider>,
  );
  return { ...view, onClose, qc };
}

describe("ProviderSettingsDialog", () => {
  it("sets Gemini's default thinking effort and keeps its other settings", async () => {
    let patchBody: Record<string, unknown> | null = null;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers/gemini" && init?.method === "PATCH") {
          patchBody = JSON.parse(String(init.body)) as Record<string, unknown>;
          return jsonReply(200, makeProvider({ id: "gemini" }));
        }
        return jsonReply(404);
      }),
    );
    const onClose = vi.fn();
    renderDialog(makeProvider({ id: "gemini", settings: { default_effort: "medium", keep: 1 } }), onClose);

    const effort = screen.getByLabelText("Default effort") as HTMLSelectElement;
    expect(effort.value).toBe("medium");
    fireEvent.change(effort, { target: { value: "high" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(patchBody).toMatchObject({ settings: { default_effort: "high", keep: 1 } });
  });

  it("shows no effort setting for providers other than Gemini", () => {
    renderDialog(makeProvider({ id: "freepi" }));
    expect(screen.queryByLabelText("Default effort")).toBeNull();
  });

  it("supports keyboard arrow navigation in the avatar grid, color swatches, and saves profile", async () => {
    let patchBody: Record<string, unknown> | null = null;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers/nexa" && init?.method === "PATCH") {
          patchBody = JSON.parse(String(init.body)) as Record<string, unknown>;
          return jsonReply(200, makeProvider({ id: "nexa", kind: "openai-compat", display: "Nexa" }));
        }
        return jsonReply(404);
      }),
    );

    const onClose = vi.fn();
    renderDialog(makeProvider({ id: "nexa", kind: "openai-compat", display: "Nexa" }), onClose);

    const letterRadio = screen.getByRole("radio", { name: "Letter" });
    expect(letterRadio.getAttribute("aria-checked")).toBe("true");

    // ArrowRight moves Letter -> Neko -> Kitsune.
    fireEvent.keyDown(letterRadio, { key: "ArrowRight" });
    const nekoRadio = screen.getByRole("radio", { name: "Neko" });
    expect(nekoRadio.getAttribute("aria-checked")).toBe("true");

    fireEvent.keyDown(nekoRadio, { key: "ArrowRight" });
    const kitsuneRadio = screen.getByRole("radio", { name: "Kitsune" });
    expect(kitsuneRadio.getAttribute("aria-checked")).toBe("true");

    // Pick a color swatch.
    fireEvent.click(screen.getByRole("radio", { name: "Sky" }));

    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(patchBody).toMatchObject({
      display: "Nexa",
      profile: { avatar: "kitsune", color: "#7DD3FC" },
    });
  });

  it("saves a provider with no RPM limit (rpm: null) after changing only the avatar", async () => {
    const patches: Record<string, unknown>[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers/freepi" && init?.method === "PATCH") {
          patches.push(JSON.parse(String(init.body)) as Record<string, unknown>);
          return jsonReply(200, makeProvider({ id: "freepi", display: "Free Pi" }));
        }
        return jsonReply(404);
      }),
    );

    const onClose = vi.fn();
    renderDialog(
      makeProvider({
        id: "freepi",
        display: "Free Pi",
        gates: { rpm: null, concurrency: 2, queue_wait_ms: 30000, min_interval_ms: 0 },
      }),
      onClose,
    );

    expect((screen.getByLabelText("Requests / minute") as HTMLInputElement).value).toBe("");
    fireEvent.click(screen.getByRole("radio", { name: "Neko" }));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(screen.queryByRole("alert")).toBeNull();
    expect(patches).toHaveLength(1);
    expect(patches[0]).toMatchObject({
      profile: { avatar: "neko" },
      gates: { rpm: null, concurrency: 2 },
    });
  });

  it("sends rpm null when the RPM field is cleared or set to 0", async () => {
    const patches: Record<string, unknown>[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers/nexa" && init?.method === "PATCH") {
          patches.push(JSON.parse(String(init.body)) as Record<string, unknown>);
          return jsonReply(200, makeProvider({ id: "nexa" }));
        }
        return jsonReply(404);
      }),
    );

    const onClose = vi.fn();
    renderDialog(makeProvider({ id: "nexa" }), onClose);
    fireEvent.change(screen.getByLabelText("Requests / minute"), { target: { value: "0" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(patches[0]).toMatchObject({ gates: { rpm: null } });

    cleanup();
    const onClose2 = vi.fn();
    renderDialog(makeProvider({ id: "nexa" }), onClose2);
    fireEvent.change(screen.getByLabelText("Requests / minute"), { target: { value: "" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(onClose2).toHaveBeenCalledTimes(1));
    expect(patches[1]).toMatchObject({ gates: { rpm: null } });
  });

  it("validates uploaded avatar type and size client-side and shows server 415/413 inline", async () => {
    let uploadStatus = 415;
    const fetchMock = vi.fn(async (path: string, init?: RequestInit) => {
      if (path === "/api/admin/providers/nexa/avatar" && init?.method === "PUT") {
        if (uploadStatus === 415) {
          return jsonReply(415, {
            error: { code: "unsupported_media_type", message: "SVG images are not allowed." },
          });
        }
        return jsonReply(413, {
          error: { code: "payload_too_large", message: "Avatar exceeds 256 KB limit." },
        });
      }
      return jsonReply(404);
    });
    vi.stubGlobal("fetch", fetchMock);

    renderDialog(makeProvider({ id: "nexa", kind: "openai-compat", display: "Nexa" }));
    const fileInput = screen.getByLabelText("Upload avatar file") as HTMLInputElement;

    // 1. Client-side rejects SVG.
    const svgFile = new File(["<svg/>"], "logo.svg", { type: "image/svg+xml" });
    fireEvent.change(fileInput, { target: { files: [svgFile] } });
    expect(screen.getByRole("alert").textContent).toMatch(/PNG, JPG, or WebP/i);
    expect(fetchMock).not.toHaveBeenCalled();

    // 2. Client-side rejects > 256 KB.
    const bigPng = new File([new Uint8Array(256 * 1024 + 1)], "huge.png", { type: "image/png" });
    fireEvent.change(fileInput, { target: { files: [bigPng] } });
    expect(screen.getByRole("alert").textContent).toMatch(/256 KB/i);
    expect(fetchMock).not.toHaveBeenCalled();

    // 3. Valid file hits server -> server 415 shown inline, edits kept.
    const okPng = new File([new Uint8Array(128)], "avatar.png", { type: "image/png" });
    fireEvent.change(fileInput, { target: { files: [okPng] } });
    fireEvent.change(screen.getByLabelText("Display name"), { target: { value: "Nexa Prime" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(
        screen.getAllByRole("alert").some((a) => /SVG images are not allowed/i.test(a.textContent ?? "")),
      ).toBe(true),
    );
    expect((screen.getByLabelText("Display name") as HTMLInputElement).value).toBe("Nexa Prime");

    // 4. Retry returns server 413 -> shown inline.
    uploadStatus = 413;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() =>
      expect(screen.getAllByRole("alert").some((a) => /256 KB/i.test(a.textContent ?? ""))).toBe(true),
    );
  });

  it("keeps edits and offers Retry on save failure, then succeeds on retry", async () => {
    let attempts = 0;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers/gemini" && init?.method === "PATCH") {
          attempts += 1;
          if (attempts === 1) {
            return jsonReply(500, { error: { code: "internal", message: "Database locked" } });
          }
          return jsonReply(200, makeProvider({ id: "gemini", display: "Gemini Pro" }));
        }
        return jsonReply(404);
      }),
    );

    const onClose = vi.fn();
    renderDialog(makeProvider({ id: "gemini", display: "Gemini" }), onClose);

    fireEvent.change(screen.getByLabelText("Display name"), { target: { value: "Gemini Pro" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(screen.getByRole("alert").textContent).toMatch(/Database locked/i));
    expect(onClose).not.toHaveBeenCalled();
    expect((screen.getByLabelText("Display name") as HTMLInputElement).value).toBe("Gemini Pro");

    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
  });

  it("closes at once when clean, through Cancel, Close, Escape and backdrop", async () => {
    for (const how of ["Cancel", "Close", "Escape", "backdrop"] as const) {
      const onClose = vi.fn();
      const { container } = renderDialog(makeProvider({ id: "gemini", display: "Gemini" }), onClose);
      const dialogEl = container.querySelector("dialog") as HTMLDialogElement;
      if (how === "Escape") {
        fireEvent(dialogEl, new Event("cancel", { bubbles: true, cancelable: true }));
      } else if (how === "backdrop") {
        fireEvent.click(dialogEl);
      } else {
        fireEvent.click(screen.getByRole("button", { name: how }));
      }
      expect(onClose).toHaveBeenCalledTimes(1);
      expect(screen.queryByRole("heading", { name: "Discard changes?" })).toBeNull();
      cleanup();
    }
  });

  it("asks to discard changes on Cancel, Close, Escape and backdrop when dirty", async () => {
    for (const how of ["Cancel", "Close", "Escape", "backdrop"] as const) {
      const onClose = vi.fn();
      const { container } = renderDialog(makeProvider({ id: "gemini", display: "Gemini" }), onClose);
      const dialogEl = container.querySelector("dialog") as HTMLDialogElement;
      fireEvent.change(screen.getByLabelText("Display name"), { target: { value: "Gemini Edited" } });
      if (how === "Escape") {
        fireEvent(dialogEl, new Event("cancel", { bubbles: true, cancelable: true }));
      } else if (how === "backdrop") {
        fireEvent.click(dialogEl);
      } else {
        fireEvent.click(screen.getByRole("button", { name: how }));
      }
      expect(await screen.findByRole("heading", { name: "Discard changes?" })).toBeTruthy();
      expect(onClose).not.toHaveBeenCalled();

      // Cancel / keep editing keeps the open form and its typed value.
      const cancelButtons = screen.getAllByRole("button", { name: "Cancel" });
      fireEvent.click(cancelButtons[cancelButtons.length - 1] as HTMLButtonElement);
      await waitFor(() => expect(screen.queryByRole("heading", { name: "Discard changes?" })).toBeNull());
      expect((screen.getByLabelText("Display name") as HTMLInputElement).value).toBe("Gemini Edited");
      expect(onClose).not.toHaveBeenCalled();

      // Confirm Discard closes the dialog.
      if (how === "Escape") {
        fireEvent(dialogEl, new Event("cancel", { bubbles: true, cancelable: true }));
      } else if (how === "backdrop") {
        fireEvent.click(dialogEl);
      } else {
        fireEvent.click(screen.getByRole("button", { name: how }));
      }
      expect(await screen.findByRole("heading", { name: "Discard changes?" })).toBeTruthy();
      fireEvent.click(screen.getByRole("button", { name: "Discard" }));
      await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
      cleanup();
    }
  });

  it("asks to discard changes on close when dirty, and keeps edits if user cancels discard", async () => {
    const onClose = vi.fn();
    renderDialog(makeProvider({ id: "gemini", display: "Gemini" }), onClose);

    fireEvent.change(screen.getByLabelText("Display name"), { target: { value: "Gemini Edited" } });
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    expect(await screen.findByRole("heading", { name: "Discard changes?" })).toBeTruthy();
    expect(onClose).not.toHaveBeenCalled();

    // Cancel the confirm dialog -> keeps Configure open with edits.
    const cancelButtons = screen.getAllByRole("button", { name: "Cancel" });
    fireEvent.click(cancelButtons[cancelButtons.length - 1] as HTMLButtonElement);
    await waitFor(() => expect(screen.queryByRole("heading", { name: "Discard changes?" })).toBeNull());
    expect((screen.getByLabelText("Display name") as HTMLInputElement).value).toBe("Gemini Edited");

    // Try closing again and confirm Discard.
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(await screen.findByRole("heading", { name: "Discard changes?" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Discard" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
  });

  it("shows agy reserve (0-50 %) for Antigravity and saves via PUT /api/admin/settings/agy", async () => {
    let agyPutBody: Record<string, unknown> | null = null;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/settings/agy" && (!init?.method || init.method === "GET")) {
          return jsonReply(200, { reserve_percent: 10 });
        }
        if (path === "/api/admin/settings/agy" && init?.method === "PUT") {
          agyPutBody = JSON.parse(String(init.body)) as Record<string, unknown>;
          return jsonReply(200, agyPutBody);
        }
        if (path === "/api/admin/providers/antigravity" && init?.method === "PATCH") {
          return jsonReply(
            200,
            makeProvider({ id: "antigravity", kind: "antigravity", display: "Antigravity" }),
          );
        }
        return jsonReply(404);
      }),
    );

    const onClose = vi.fn();
    renderDialog(makeProvider({ id: "antigravity", kind: "antigravity", display: "Antigravity" }), onClose);

    const agyInput = (await screen.findByLabelText(/agy reserve/i)) as HTMLInputElement;
    await waitFor(() => expect(agyInput.value).toBe("10"));

    // Invalid value > 50 is rejected client-side.
    fireEvent.change(agyInput, { target: { value: "75" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByRole("alert")).toBeTruthy();
    expect(agyPutBody).toBeNull();

    // Valid value 25 saves.
    fireEvent.change(agyInput, { target: { value: "25" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(agyPutBody).toEqual({ reserve_percent: 25 });
  });
});
