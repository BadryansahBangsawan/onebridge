import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { ShellContext } from "../shell/ShellContext";
import { KeysPage } from "./KeysPage";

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

function renderKeysPage() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <ShellContext.Provider
        value={{
          caps: {
            browser_login: true,
            version: "0.1.21",
            auth: "loopback",
            api_base: "http://127.0.0.1:20140/v1",
          },
          stream: "live",
          openDrawer: () => {},
          openCommand: () => {},
        }}
      >
        <KeysPage />
      </ShellContext.Provider>
    </QueryClientProvider>,
  );
}

describe("KeysPage", () => {
  it("shows endpoint card, 127.0.0.1 explanation, quick test curl, API docs dialog, and latency split", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      const json = (data: unknown) =>
        new Response(JSON.stringify(data), { status: 200, headers: { "content-type": "application/json" } });
      if (url.includes("/api/admin/stats/latency")) {
        return json({
          n: 42,
          ttft_ms: 669,
          before_provider_ms: 4,
          provider_ms: 663,
          after_commit_ms: 2,
          per_provider: [{ provider: "antigravity", n: 42, ttft_ms: 669, provider_ms: 663 }],
        });
      }
      if (url.includes("/api/admin/keys")) {
        return json([
          {
            id: "key_omp_1eV6",
            name: "omp-mac",
            scopes: [{ kind: "pool" }],
            created_at_ms: 1_700_000_000_000,
            last_used_at_ms: null,
            revoked_at_ms: null,
          },
        ]);
      }
      return json([]);
    });

    renderKeysPage();

    const endpoint = await screen.findByRole("region", { name: "Endpoint" });
    expect(within(endpoint).getByText("http://127.0.0.1:20140/v1")).toBeTruthy();
    expect(within(endpoint).getByText(/127\.0\.0\.1 means/)).toBeTruthy();
    expect(within(endpoint).getByText("/v1")).toBeTruthy();
    expect(within(endpoint).getByText("/p/<provider>/v1")).toBeTruthy();
    expect(within(endpoint).getByText("/mcp")).toBeTruthy();
    expect(screen.getByText(/curl http:\/\/127\.0\.0\.1:20140\/v1\/models/)).toBeTruthy();

    // Latency split shows the three measured parts and never client -> OneBridge
    expect(await screen.findByText("Where the time goes")).toBeTruthy();
    expect(screen.getByText("669 ms")).toBeTruthy();
    expect(screen.getByText("OneBridge, before the provider")).toBeTruthy();
    expect(screen.getByText("4 ms")).toBeTruthy();
    expect(screen.getByText("Provider, to first token")).toBeTruthy();
    expect(screen.getByText("663 ms")).toBeTruthy();
    expect(screen.getByText("OneBridge, after")).toBeTruthy();
    expect(screen.getByText("2 ms")).toBeTruthy();
    expect(screen.queryByText(/client\s*[-→>]+\s*onebridge/i)).toBeNull();

    // Keys list is rendered on the page
    expect(await screen.findByText("omp-mac")).toBeTruthy();

    // API docs & curl dialog opens from this page
    fireEvent.click(screen.getAllByRole("button", { name: "API docs & curl" })[0] as HTMLElement);
    expect(await screen.findByRole("heading", { name: "API reference" })).toBeTruthy();
    fireEvent.click(screen.getAllByRole("button", { name: "Close" })[0] as HTMLElement);
  });

  it("shows empty state for latency split when n = 0 and Retry on error", async () => {
    let failLatency = true;
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      if (url.includes("/api/admin/stats/latency")) {
        if (failLatency) {
          return new Response(JSON.stringify({ error: { code: "internal", message: "Stats unavailable" } }), {
            status: 500,
            headers: { "content-type": "application/json" },
          });
        }
        return new Response(
          JSON.stringify({
            n: 0,
            ttft_ms: null,
            before_provider_ms: null,
            provider_ms: null,
            after_commit_ms: null,
            per_provider: [],
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      return new Response(JSON.stringify([]), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });

    renderKeysPage();

    expect(await screen.findByText("Stats unavailable")).toBeTruthy();
    failLatency = false;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));

    await waitFor(() => expect(screen.getByText(/No requests yet/i)).toBeTruthy());
    expect(screen.queryByText(/client\s*[-→>]+\s*onebridge/i)).toBeNull();
  });
});
