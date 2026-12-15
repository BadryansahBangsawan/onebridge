import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { ApiKey } from "../../lib/api";
import { KeysPanel } from "./KeysPanel";

const ACTIVE_KEY: ApiKey = {
  id: "key_omp_3f9a",
  name: "omp-mac",
  scopes: [{ kind: "pool" }, { kind: "mcp" }],
  created_at_ms: 1_700_000_000_000,
  last_used_at_ms: 1_700_000_100_000,
  revoked_at_ms: null,
};

const REVOKED_KEY: ApiKey = {
  id: "key_old_9b12",
  name: "old-laptop",
  scopes: [{ kind: "pool" }],
  created_at_ms: 1_690_000_000_000,
  last_used_at_ms: null,
  revoked_at_ms: 1_695_000_000_000,
};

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
  vi.restoreAllMocks();
});

function renderKeys() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <KeysPanel />
    </QueryClientProvider>,
  );
}

describe("KeysPanel names", () => {
  it("keeps a truncated key name reachable in full", async () => {
    const longName = "a key with a very long name that someone typed in a hurry";
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      const body = url.includes("/api/admin/keys") ? [{ ...ACTIVE_KEY, name: longName }] : [];
      return new Response(JSON.stringify(body), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });

    renderKeys();

    const name = await screen.findByText(longName);
    expect(name.className).toContain("truncate");
    expect(name.getAttribute("title")).toBe(longName);
  });
});

describe("KeysPanel rotation", () => {
  it("confirms by key name, rotates active key via POST /api/admin/keys/{id}/rotate, and shows the new token once", async () => {
    let keysList: ApiKey[] = [ACTIVE_KEY, REVOKED_KEY];
    const rotateCalls: string[] = [];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      const json = (data: unknown, status = 200) =>
        new Response(JSON.stringify(data), {
          status,
          headers: { "content-type": "application/json" },
        });

      if (url.includes("/api/admin/keys/key_omp_3f9a/rotate") && method === "POST") {
        rotateCalls.push(url);
        const replacement: ApiKey = {
          ...ACTIVE_KEY,
          id: "key_omp_7c4e",
          created_at_ms: 1_700_000_500_000,
          last_used_at_ms: null,
        };
        keysList = [replacement, { ...ACTIVE_KEY, revoked_at_ms: 1_700_000_500_000 }, REVOKED_KEY];
        return json({ key: replacement, token: "ob_test_0000000000007c4e" });
      }
      if (url.includes("/api/admin/keys")) return json(keysList);
      return json([]);
    });

    renderKeys();
    expect(await screen.findByText("omp-mac")).toBeTruthy();

    // Active key has Rotate; revoked key does not
    expect(screen.getByRole("button", { name: "Rotate omp-mac" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Rotate old-laptop" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Rotate omp-mac" }));
    const dialog = screen.getByRole("dialog", { name: "Rotate API key" });
    expect(within(dialog).getByText("omp-mac")).toBeTruthy();

    fireEvent.click(within(dialog).getByRole("button", { name: "Rotate key" }));
    await waitFor(() => expect(rotateCalls).toHaveLength(1));

    // One-time token is shown with a Copy control
    expect(await within(dialog).findByText("ob_test_0000000000007c4e")).toBeTruthy();
    expect(within(dialog).getByRole("button", { name: "Copy" })).toBeTruthy();

    // List refreshes to include the rotated key id suffix
    expect(await screen.findByText(/ob_••••7c4e/)).toBeTruthy();
  });

  it("keeps the rotate dialog open and displays the server error if rotation fails", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      if (url.includes("/rotate") && method === "POST") {
        return new Response(JSON.stringify({ error: { code: "internal", message: "Key store locked" } }), {
          status: 500,
          headers: { "content-type": "application/json" },
        });
      }
      return new Response(JSON.stringify([ACTIVE_KEY]), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });

    renderKeys();
    fireEvent.click(await screen.findByRole("button", { name: "Rotate omp-mac" }));
    const dialog = screen.getByRole("dialog", { name: "Rotate API key" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Rotate key" }));

    expect((await within(dialog).findByRole("alert")).textContent).toContain("Key store locked");
  });
});

describe("KeysPanel revoked keys", () => {
  function serve(keys: ApiKey[]) {
    vi.spyOn(globalThis, "fetch").mockImplementation(
      async () =>
        new Response(JSON.stringify(keys), {
          status: 200,
          headers: { "content-type": "application/json" },
        }),
    );
  }

  it("hides revoked keys until the owner asks to see them", async () => {
    serve([ACTIVE_KEY, REVOKED_KEY, { ...REVOKED_KEY, id: "key_tmp_1", name: "temp-1" }]);
    renderKeys();
    expect(await screen.findByText("omp-mac")).toBeTruthy();
    expect(screen.queryByText("old-laptop")).toBeNull();

    const toggle = screen.getByRole("button", { name: "Show 2 revoked" });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(toggle);
    expect(screen.getByText("old-laptop")).toBeTruthy();
    expect(screen.getByText("temp-1")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Hide revoked" }));
    expect(screen.queryByText("old-laptop")).toBeNull();
  });

  it("says no key is active when every key was revoked", async () => {
    serve([REVOKED_KEY]);
    renderKeys();
    expect(await screen.findByText("No active API keys")).toBeTruthy();
    expect(screen.getAllByRole("button", { name: /Create/ })).toHaveLength(1);
    expect(screen.getByRole("button", { name: "Show 1 revoked" })).toBeTruthy();
  });
});
