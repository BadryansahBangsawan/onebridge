import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { Capabilities } from "../../lib/api";
import { ShellContext } from "../shell/ShellContext";
import { OverviewPage } from "./OverviewPage";

vi.mock("@tanstack/react-router", () => ({
  Link: ({ children, to, ...rest }: { children: ReactNode; to: string; [k: string]: unknown }) => (
    <a href={to} {...rest}>
      {children}
    </a>
  ),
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
  vi.unstubAllGlobals();
});

const CAPS: Capabilities = {
  browser_login: true,
  version: "0.1.9",
  auth: "loopback",
  api_base: "http://127.0.0.1:20140/v1",
  host_name: "mac",
};

function jsonReply(body: unknown) {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "content-type": "application/json" },
  });
}

describe("OverviewPage", () => {
  it("renders v3 KPI strip from overview.kpis, opens Connect client dialog, and probes quota_low attention inline", async () => {
    const probed: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string, init?: RequestInit) => {
        if (input === "/api/admin/overview") {
          return jsonReply({
            today: { requests: 4812, tokens: 18_400_000, error_rate: 0.019, ttft_p50_ms: 940 },
            kpis: {
              requests_today: 4812,
              requests_delta_pct: 12,
              tokens_today: 18_400_000,
              success_rate: 0.981,
              errors_today: 92,
              ttft_p50_ms: 940,
              failovers_today: 14,
            },
            per_minute: [{ minute_ms: Math.floor(Date.now() / 60_000) * 60_000, requests: 20, errors: 1 }],
            providers: [
              {
                id: "gemini",
                display: "Gemini Web",
                health: "healthy",
                accounts_ready: 7,
                accounts_total: 8,
              },
            ],
            attention: [
              {
                kind: "quota_low",
                provider: "gemini",
                account_id: "acc-4",
                account_name: "acc4",
                message: "acc4 out of 5h quota",
                ts_ms: Date.now() - 60_000,
              },
            ],
            activity: [
              {
                ts_ms: Date.now() - 30_000,
                level: "info",
                kind: "failover",
                provider: "gemini",
                message: "Failover acc4 → acc5",
              },
            ],
          });
        }
        if (input === "/api/admin/accounts/acc-4/probe" && init?.method === "POST") {
          probed.push("acc-4");
          return jsonReply({ id: "acc-4", provider: "gemini", name: "acc4", status: "active" });
        }
        if (input.startsWith("/api/admin/usage")) {
          return jsonReply({
            totals: {
              requests: 4812,
              tokens_in: 10_000_000,
              tokens_out: 8_400_000,
              tokens_cached: 0,
              tokens_reasoning: 0,
              error_rate: 0.019,
              ttft_p50_ms: 940,
            },
            daily: [],
            by_provider: [],
            by_model: [],
          });
        }
        return jsonReply([]);
      }),
    );

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ShellContext.Provider
          value={{ caps: CAPS, stream: "live", openDrawer: () => {}, openCommand: () => {} }}
        >
          <OverviewPage />
        </ShellContext.Provider>
      </QueryClientProvider>,
    );

    await waitFor(() => expect(screen.getByText("4,812")).toBeTruthy());
    expect(screen.getByText("+12%")).toBeTruthy();
    expect(screen.getByText("92 err")).toBeTruthy();
    expect(screen.getByText("Failovers")).toBeTruthy();
    expect(screen.getByText("14")).toBeTruthy();
    expect(screen.getByText("Live activity")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Probe" }));
    await waitFor(() => expect(probed).toEqual(["acc-4"]));

    fireEvent.click(screen.getAllByRole("button", { name: /Connect client/i })[0] as HTMLElement);
    expect(await screen.findByRole("heading", { name: "Connect a client" })).toBeTruthy();
  });

  it("hides Failovers and delta pill cleanly when overview.kpis is absent (older peer)", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string) => {
        if (input === "/api/admin/overview") {
          return jsonReply({
            today: { requests: 120, tokens: 50_000, error_rate: 0.05, ttft_p50_ms: 500 },
            per_minute: [{ minute_ms: Math.floor(Date.now() / 60_000) * 60_000, requests: 5, errors: 0 }],
            providers: [
              { id: "gemini", display: "Gemini", health: "healthy", accounts_ready: 1, accounts_total: 1 },
            ],
            attention: [],
            activity: [],
          });
        }
        if (input.startsWith("/api/admin/usage")) {
          return jsonReply({
            totals: {
              requests: 120,
              tokens_in: 30_000,
              tokens_out: 20_000,
              tokens_cached: 0,
              tokens_reasoning: 0,
              error_rate: 0.05,
              ttft_p50_ms: 500,
            },
            daily: [],
            by_provider: [],
            by_model: [],
          });
        }
        return jsonReply([]);
      }),
    );

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ShellContext.Provider
          value={{ caps: CAPS, stream: "live", openDrawer: () => {}, openCommand: () => {} }}
        >
          <OverviewPage />
        </ShellContext.Provider>
      </QueryClientProvider>,
    );

    await waitFor(() => expect(screen.getByText("120")).toBeTruthy());
    expect(screen.queryByText("Failovers")).toBeNull();
    expect(screen.queryByText(/err$/)).toBeNull();
  });

  it("shows no success rate before the first request instead of 100%", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string) => {
        if (input === "/api/admin/overview") {
          return jsonReply({
            today: { requests: 0, tokens: 0, error_rate: 0, ttft_p50_ms: null },
            per_minute: [],
            providers: [
              { id: "free", display: "Free lane", health: "healthy", accounts_ready: 1, accounts_total: 1 },
            ],
            attention: [],
            activity: [],
            kpis: {
              requests_today: 0,
              tokens_today: 0,
              success_rate: null,
              errors_today: 0,
              ttft_p50_ms: null,
              failovers_today: 0,
              requests_delta_pct: null,
            },
          });
        }
        if (input.startsWith("/api/admin/usage")) {
          return jsonReply({
            totals: {
              requests: 0,
              tokens_in: 0,
              tokens_out: 0,
              tokens_cached: 0,
              tokens_reasoning: 0,
              error_rate: 0,
              ttft_p50_ms: null,
            },
            daily: [],
            by_provider: [],
            by_model: [],
          });
        }
        return jsonReply([]);
      }),
    );

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ShellContext.Provider
          value={{ caps: CAPS, stream: "live", openDrawer: () => {}, openCommand: () => {} }}
        >
          <OverviewPage />
        </ShellContext.Provider>
      </QueryClientProvider>,
    );

    await waitFor(() => expect(screen.getAllByText("Success").length).toBeGreaterThan(0));
    expect(screen.queryAllByText("100%")).toHaveLength(0);
  });
});
