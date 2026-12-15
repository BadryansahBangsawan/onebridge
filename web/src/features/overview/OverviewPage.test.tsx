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

const dialogOpeners = new WeakMap<HTMLDialogElement, HTMLElement | null>();

beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function showModal() {
    dialogOpeners.set(this, document.activeElement as HTMLElement | null);
    this.setAttribute("open", "");
  };
  HTMLDialogElement.prototype.close = function close() {
    this.removeAttribute("open");
    dialogOpeners.get(this)?.focus();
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

  it("shows Antigravity switches and weekly quota only once it has accounts", async () => {
    const agyRow = (accounts: number) => ({
      id: "antigravity",
      display: "Antigravity",
      health: accounts ? "healthy" : "idle",
      accounts_ready: accounts,
      accounts_total: accounts,
    });
    const render_ = (accounts: number, weekly: number | null) => {
      vi.stubGlobal(
        "fetch",
        vi.fn(async (input: string) => {
          if (input === "/api/admin/overview")
            return jsonReply({
              today: { requests: 0, tokens: 0, error_rate: 0, ttft_p50_ms: null },
              per_minute: [],
              providers: [agyRow(accounts)],
              attention: [],
              activity: [],
            });
          if (input === "/api/admin/providers")
            return jsonReply([
              {
                id: "antigravity",
                kind: "antigravity",
                display: "Antigravity",
                enabled: true,
                health: accounts ? "healthy" : "idle",
                accounts_ready: accounts,
                accounts_total: accounts,
                models: 0,
                endpoint: "/p/antigravity/v1",
                strategy: "rotate",
                gates: { rpm: 60, concurrency: 4, queue_wait_ms: 30_000, min_interval_ms: 0 },
                settings: {},
                removable: false,
                antigravity: { switches_24h: 3, weekly_left_pct: weekly, reserve: 5 },
              },
            ]);
          return jsonReply([]);
        }),
      );
      const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
      return render(
        <QueryClientProvider client={qc}>
          <ShellContext.Provider
            value={{ caps: CAPS, stream: "live", openDrawer: () => {}, openCommand: () => {} }}
          >
            <OverviewPage />
          </ShellContext.Provider>
        </QueryClientProvider>,
      );
    };

    const empty = render_(0, null);
    expect(await empty.findByText("Antigravity")).toBeTruthy();
    await waitFor(() => expect(empty.getByText("requests")).toBeTruthy());
    expect(empty.queryByText("switches")).toBeNull();
    empty.unmount();

    const pooled = render_(2, 74);
    expect(await pooled.findByText("week left")).toBeTruthy();
    expect(pooled.getByText("74%")).toBeTruthy();
    expect(pooled.getByText("switches").previousElementSibling?.textContent).toBe("3");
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

  it("omits the decorative built-in/custom pill in the Overview Providers card while keeping Manage and per-row health pills", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string) => {
        if (input === "/api/admin/overview") {
          return jsonReply({
            today: { requests: 10, tokens: 1000, error_rate: 0, ttft_p50_ms: 200 },
            per_minute: [],
            providers: [
              {
                id: "gemini",
                display: "Gemini Web",
                health: "healthy",
                accounts_ready: 1,
                accounts_total: 1,
              },
              { id: "nexa", display: "Nexa", health: "healthy", accounts_ready: 1, accounts_total: 1 },
            ],
            attention: [],
            activity: [],
          });
        }
        if (input === "/api/admin/providers") {
          return jsonReply([
            {
              id: "gemini",
              kind: "gemini",
              display: "Gemini Web",
              enabled: true,
              health: "healthy",
              accounts_ready: 1,
              accounts_total: 1,
              models: 4,
              endpoint: "/p/gemini/v1",
              strategy: "rotate",
              gates: { rpm: 0, concurrency: 2, queue_wait_ms: 30000, min_interval_ms: 0 },
              settings: {},
              removable: false,
            },
            {
              id: "nexa",
              kind: "openai-compat",
              display: "Nexa",
              enabled: true,
              health: "healthy",
              accounts_ready: 1,
              accounts_total: 1,
              models: 4,
              endpoint: "/p/nexa/v1",
              strategy: "rotate",
              gates: { rpm: 0, concurrency: 2, queue_wait_ms: 30000, min_interval_ms: 0 },
              settings: {},
              removable: true,
            },
          ]);
        }
        if (input.startsWith("/api/admin/usage")) {
          return jsonReply({
            totals: {
              requests: 10,
              tokens_in: 500,
              tokens_out: 500,
              tokens_cached: 0,
              tokens_reasoning: 0,
              error_rate: 0,
              ttft_p50_ms: 200,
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

    await waitFor(() => expect(screen.getByText("Gemini Web")).toBeTruthy());
    await waitFor(() => expect(screen.getByText("Nexa")).toBeTruthy());
    expect(screen.queryByText(/built-in/i)).toBeNull();
    expect(screen.getByRole("link", { name: /Manage/i })).toBeTruthy();
    expect(screen.getAllByText("Healthy").length).toBeGreaterThanOrEqual(2);
  });

  it("sends a first-time user to the API keys page from the empty state", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string) => {
        if (input === "/api/admin/overview") {
          return jsonReply({
            today: { requests: 0, tokens: 0, error_rate: 0, ttft_p50_ms: null },
            per_minute: [],
            providers: [],
            attention: [],
            activity: [],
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

    expect(await screen.findByText("No traffic yet")).toBeTruthy();
    expect(screen.getByText(/with a key from API keys/i)).toBeTruthy();
    const link = screen.getByRole("link", { name: "API keys" });
    expect(link.getAttribute("href")).toBe("/keys");
  });

  it("returns focus to the Re-login button after closing the dialog", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string) => {
        if (input === "/api/admin/overview") {
          return jsonReply({
            today: { requests: 10, tokens: 1000, error_rate: 0, ttft_p50_ms: 200 },
            per_minute: [],
            providers: [],
            attention: [
              {
                kind: "account_expired",
                provider: "gemini",
                account_id: "acc-1",
                account_name: "main",
                message: "main needs a new sign-in",
                ts_ms: Date.now() - 60_000,
              },
            ],
            activity: [],
          });
        }
        if (input === "/api/admin/accounts") {
          return jsonReply([
            {
              id: "acc-1",
              provider: "gemini",
              name: "main",
              label: "",
              group: "",
              plan: "",
              priority: 0,
              status: "expired",
              status_reason: "",
              quota: [],
              details: {},
              proxy_url_set: false,
              secret_hint: "1234",
              created_at_ms: 1,
            },
          ]);
        }
        if (input.startsWith("/api/admin/usage")) {
          return jsonReply({
            totals: {
              requests: 10,
              tokens_in: 500,
              tokens_out: 500,
              tokens_cached: 0,
              tokens_reasoning: 0,
              error_rate: 0,
              ttft_p50_ms: 200,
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

    const reloginButton = await screen.findByRole("button", { name: "Re-login" });
    reloginButton.focus();
    fireEvent.click(reloginButton);
    const closeButton = await screen.findByRole("button", { name: "Close" });
    fireEvent.click(closeButton);
    await waitFor(() => expect(document.activeElement).toBe(reloginButton));
  });
});
