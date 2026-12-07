import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { Capabilities, Provider } from "../../lib/api";
import { ShellContext } from "../shell/ShellContext";
import { ProvidersPage } from "./ProvidersPage";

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

const CAPS: Capabilities = {
  browser_login: true,
  version: "0.1.4",
  auth: "loopback",
  api_base: "http://127.0.0.1:20199/v1",
  host_name: "mac",
};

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
    ...overrides,
  };
}

function renderProviders() {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return render(
    <QueryClientProvider client={qc}>
      <ShellContext.Provider
        value={{ caps: CAPS, stream: "live", openDrawer: () => {}, openCommand: () => {} }}
      >
        <ProvidersPage />
      </ShellContext.Provider>
    </QueryClientProvider>,
  );
}

describe("ProvidersPage", () => {
  it("renders 24h stat boxes directly from provider.stats_24h without querying 30d usage", async () => {
    const fetchMock = vi.fn(async (path: string) => {
      if (path === "/api/admin/providers") {
        return jsonReply(200, [
          makeProvider({
            id: "gemini",
            display: "Gemini Web",
            stats_24h: { requests: 3104, errors: 43, success_rate: 0.986, ttft_p50_ms: 1200 },
          }),
          makeProvider({
            id: "freecode",
            display: "freecode",
            stats_24h: { requests: 0, errors: 0, success_rate: null, ttft_p50_ms: null },
          }),
        ]);
      }
      if (path === "/api/admin/combos") return jsonReply(200, []);
      return jsonReply(404);
    });
    vi.stubGlobal("fetch", fetchMock);

    renderProviders();
    await waitFor(() => expect(screen.getByText("Gemini Web")).toBeTruthy());
    expect(screen.getByText("3,104")).toBeTruthy();
    expect(screen.getByText("1.2 s")).toBeTruthy();
    expect(screen.getByText("98.6%")).toBeTruthy();
    expect(screen.getByText("0")).toBeTruthy();
    expect(fetchMock.mock.calls.some(([p]) => String(p).startsWith("/api/admin/usage"))).toBe(false);
  });

  it("runs POST /api/admin/test-all and displays per-provider results including disabled and no_active_account", async () => {
    const fetchMock = vi.fn(async (path: string, init?: RequestInit) => {
      if (path === "/api/admin/providers") {
        return jsonReply(200, [
          makeProvider({ id: "gemini", display: "Gemini Web" }),
          makeProvider({ id: "freepi", display: "FreePi", accounts_ready: 0, accounts_total: 0 }),
          makeProvider({ id: "freecode", display: "freecode", enabled: false }),
        ]);
      }
      if (path === "/api/admin/combos") return jsonReply(200, []);
      if (path === "/api/admin/test-all" && init?.method === "POST") {
        return jsonReply(200, {
          results: [
            { provider: "gemini", ok: true, model: "gemini/gemini-2.5-flash", latency_ms: 420, error: null },
            { provider: "freepi", ok: false, model: null, latency_ms: null, error: "no_active_account" },
            { provider: "freecode", ok: false, model: null, latency_ms: null, error: "disabled" },
          ],
        });
      }
      return jsonReply(404);
    });
    vi.stubGlobal("fetch", fetchMock);

    renderProviders();
    await waitFor(() => expect(screen.getByText("Gemini Web")).toBeTruthy());

    fireEvent.click(screen.getByRole("button", { name: "Test all" }));

    await waitFor(() => expect(screen.getByText(/Answered in 420 ms/i)).toBeTruthy());
    expect(screen.getByText("gemini/gemini-2.5-flash")).toBeTruthy();
    expect(screen.getByText(/No active account/i)).toBeTruthy();
    expect(screen.getByText(/Provider is disabled/i)).toBeTruthy();
    expect(screen.getByText(/1 of 3 passed/i)).toBeTruthy();
  });

  it("shows an alert when POST /api/admin/test-all fails and updates FreePi auto_ad inline", async () => {
    let patchBody: Record<string, unknown> | null = null;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers") {
          return jsonReply(200, [
            makeProvider({ id: "freepi", display: "FreePi", settings: { auto_ad: true } }),
          ]);
        }
        if (path === "/api/admin/combos") return jsonReply(200, []);
        if (path === "/api/admin/test-all" && init?.method === "POST") {
          return jsonReply(500, { error: { code: "internal", message: "Bulk test failed" } });
        }
        if (path === "/api/admin/providers/freepi" && init?.method === "PATCH") {
          patchBody = JSON.parse(String(init.body)) as Record<string, unknown>;
          return jsonReply(
            200,
            makeProvider({ id: "freepi", display: "FreePi", settings: { auto_ad: false } }),
          );
        }
        return jsonReply(404);
      }),
    );

    renderProviders();
    await waitFor(() => expect(screen.getByText("FreePi")).toBeTruthy());

    fireEvent.click(screen.getByRole("button", { name: "Test all" }));
    await waitFor(() => expect(screen.getByRole("alert").textContent).toMatch(/Bulk test failed/i));

    fireEvent.click(screen.getByRole("switch", { name: "Report ads" }));
    await waitFor(() => expect(patchBody).toEqual({ settings: { auto_ad: false } }));
  });
});
