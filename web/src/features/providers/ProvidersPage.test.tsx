import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { Account, Capabilities, Provider } from "../../lib/api";
import { ShellContext } from "../shell/ShellContext";
import { ProvidersPage } from "./ProvidersPage";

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
    accounts_blocked: 0,
    accounts_disabled: 0,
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

function makeAccount(overrides: Partial<Account> & { id: string; provider: string }): Account {
  return {
    name: overrides.id,
    label: "",
    group: "",
    plan: "",
    priority: 0,
    status: "active",
    status_reason: "",
    quota: [],
    details: {},
    proxy_url_set: false,
    secret_hint: "1234",
    created_at_ms: 1_700_000_000_000,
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
            id: "commandcode",
            display: "Command Code",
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

  it("does not call a provider without accounts answering", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string) => {
        if (path === "/api/admin/providers") {
          return jsonReply(200, [
            makeProvider({
              id: "commandcode",
              kind: "commandcode",
              display: "Command Code",
              accounts_ready: 0,
              accounts_total: 0,
              models: 55,
            }),
          ]);
        }
        return jsonReply(200, []);
      }),
    );

    renderProviders();
    expect(await screen.findByText("No accounts yet · 55 models")).toBeTruthy();
    expect(screen.queryByText(/answering/)).toBeNull();
  });

  it("runs POST /api/admin/test-all and displays per-provider results including disabled and no_active_account", async () => {
    const fetchMock = vi.fn(async (path: string, init?: RequestInit) => {
      if (path === "/api/admin/providers") {
        return jsonReply(200, [
          makeProvider({ id: "gemini", display: "Gemini Web" }),
          makeProvider({ id: "freepi", display: "FreePi", accounts_ready: 0, accounts_total: 0 }),
          makeProvider({ id: "commandcode", display: "Command Code", enabled: false }),
        ]);
      }
      if (path === "/api/admin/combos") return jsonReply(200, []);
      if (path === "/api/admin/test-all" && init?.method === "POST") {
        return jsonReply(200, {
          results: [
            {
              provider: "gemini",
              ok: true,
              skipped: false,
              model: "gemini/gemini-2.5-flash",
              latency_ms: 420,
              error: null,
            },
            {
              provider: "freepi",
              ok: false,
              skipped: true,
              model: null,
              latency_ms: null,
              error: "no_active_account",
            },
            // An older server sends no `skipped`: a disabled provider still is not a failure.
            { provider: "commandcode", ok: false, model: null, latency_ms: null, error: "disabled" },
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
    // Providers it could not test are counted apart, not as failures.
    expect(screen.getByText("Test all finished: 1 of 1 passed · 2 skipped.")).toBeTruthy();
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

  it("renders server Down 0 of 1 for expired FreePi with Re-login and keeps shared Free lane Healthy", async () => {
    let loginStartBody: Record<string, unknown> | null = null;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers") {
          return jsonReply(200, [
            makeProvider({
              id: "freepi",
              kind: "freepi",
              display: "FreePi",
              enabled: true,
              health: "down",
              accounts_ready: 0,
              accounts_blocked: 1,
              accounts_disabled: 0,
              accounts_total: 1,
              models: 12,
              stats_24h: { requests: 14, errors: 14, success_rate: 0, ttft_p50_ms: null },
            }),
            makeProvider({
              id: "free",
              kind: "free",
              display: "Free lane",
              enabled: true,
              health: "healthy",
              accounts_ready: 1,
              accounts_blocked: 0,
              accounts_disabled: 0,
              accounts_total: 1,
              models: 10,
            }),
          ]);
        }
        if (path === "/api/admin/accounts") {
          return jsonReply(200, [
            makeAccount({
              id: "acc-fc-1",
              provider: "freepi",
              name: "fc-main",
              status: "expired",
              status_reason: "no_active_account",
            }),
          ]);
        }
        if (path === "/api/admin/combos") return jsonReply(200, []);
        if (path === "/api/admin/peers") return jsonReply(200, []);
        if (path === "/api/admin/login/start" && init?.method === "POST") {
          loginStartBody = JSON.parse(String(init.body)) as Record<string, unknown>;
          return jsonReply(200, {
            id: "fc-relogin-1",
            provider: "freepi",
            flow: "device_code",
            account_id: "acc-fc-1",
            user_code: "ABCD-1234",
            verification_url: "https://github.com/login/device?user_code=ABCD-1234",
            expires_at_ms: Date.now() + 300_000,
            interval_ms: 5000,
          });
        }
        if (path === "/api/admin/login/fc-relogin-1") {
          return jsonReply(200, { id: "fc-relogin-1", state: "pending", account_id: "acc-fc-1" });
        }
        return jsonReply(404);
      }),
    );

    renderProviders();
    await waitFor(() => expect(screen.getByText("0 of 1 account ready")).toBeTruthy());
    expect(screen.getByText("Down")).toBeTruthy();
    expect(screen.getByText(/1 expired/i)).toBeTruthy();
    expect(screen.getByText(/needs login/i)).toBeTruthy();
    expect(screen.getByText("Healthy")).toBeTruthy();
    expect(screen.getByText("1 of 1 account ready")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: /Re-login/i }));
    await waitFor(() => expect(screen.getByRole("heading", { name: "Log in again" })).toBeTruthy());
    fireEvent.click(screen.getByRole("button", { name: /Sign in to FreePi/i }));
    await waitFor(() => expect(loginStartBody).toMatchObject({ provider: "freepi", account_id: "acc-fc-1" }));
  });

  it("keeps a provider Healthy with a per-model cooling note, shows both Re-login and Resume when expired + paused coexist, and honors server blocked/disabled counts", async () => {
    let patchBody: Record<string, unknown> | null = null;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers") {
          return jsonReply(200, [
            makeProvider({
              id: "gemini",
              kind: "gemini",
              display: "Gemini",
              health: "down",
              accounts_ready: 0,
              accounts_blocked: 2,
              accounts_disabled: 0,
              accounts_total: 2,
            }),
            makeProvider({
              id: "freepi",
              kind: "freepi",
              display: "FreePi",
              health: "healthy",
              accounts_ready: 2,
              accounts_blocked: 0,
              accounts_disabled: 0,
              accounts_total: 2,
            }),
            makeProvider({
              id: "antigravity",
              kind: "openai-compat",
              display: "Custom Proxy",
              removable: true,
              health: "down",
              accounts_ready: 0,
              accounts_blocked: 1,
              accounts_disabled: 1,
              accounts_total: 2,
            }),
          ]);
        }
        if (path === "/api/admin/accounts") {
          return jsonReply(200, [
            makeAccount({ id: "acc-gem-exp", provider: "gemini", name: "gem-exp", status: "expired" }),
            makeAccount({ id: "acc-gem-p", provider: "gemini", name: "gem-p", status: "paused" }),
            makeAccount({ id: "acc-fp-1", provider: "freepi", name: "fp-1", status: "active" }),
            makeAccount({
              id: "acc-fp-2",
              provider: "freepi",
              name: "fp-2",
              status: "active",
              cooldown_until_ms: Date.now() + 120_000,
              cooldown_reason: "rate_limited",
            }),
            makeAccount({ id: "acc-custom-1", provider: "antigravity", name: "cust-1", status: "expired" }),
          ]);
        }
        if (path === "/api/admin/combos") return jsonReply(200, []);
        if (path === "/api/admin/accounts/acc-gem-p" && init?.method === "PATCH") {
          patchBody = JSON.parse(String(init.body)) as Record<string, unknown>;
          return jsonReply(
            200,
            makeAccount({ id: "acc-gem-p", provider: "gemini", name: "gem-p", status: "active" }),
          );
        }
        return jsonReply(404);
      }),
    );

    renderProviders();
    await waitFor(() => expect(screen.getByText("0 of 2 accounts ready")).toBeTruthy());

    // Gemini has BOTH expired and paused accounts -> both Re-login and Resume actions are visible.
    expect(screen.getByRole("button", { name: /^Re-login$/i })).toBeTruthy();
    const resumeBtn = screen.getByRole("button", { name: /^Resume$/i });
    expect(resumeBtn).toBeTruthy();

    // FreePi has one per-model cooldown -> stays Healthy, 2 of 2 ready, with informational cooling (model) note.
    expect(screen.getByText("Healthy")).toBeTruthy();
    expect(screen.getByText("2 of 2 accounts ready")).toBeTruthy();
    expect(screen.getByText(/1 cooling \(model\)/i)).toBeTruthy();

    // Custom openai-compat whose id is "antigravity" -> Update key (never Re-login), plus disabled count.
    expect(screen.getByRole("button", { name: /^Update key$/i })).toBeTruthy();
    expect(screen.getByText(/1 disabled/i)).toBeTruthy();

    fireEvent.click(resumeBtn);
    await waitFor(() => expect(patchBody).toEqual({ status: "active" }));
  });

  it("shows a blocked note when the server reports accounts_blocked for an active account (e.g. router ip_blocked)", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string) => {
        if (path === "/api/admin/providers") {
          return jsonReply(200, [
            makeProvider({
              id: "freepi",
              kind: "freepi",
              display: "FreePi",
              health: "down",
              accounts_ready: 0,
              accounts_blocked: 1,
              accounts_disabled: 0,
              accounts_total: 1,
            }),
          ]);
        }
        if (path === "/api/admin/accounts") {
          return jsonReply(200, [
            makeAccount({ id: "acc-fp-ip", provider: "freepi", name: "fp-ip", status: "active" }),
          ]);
        }
        if (path === "/api/admin/combos") return jsonReply(200, []);
        return jsonReply(404);
      }),
    );

    renderProviders();
    await waitFor(() => expect(screen.getByText("0 of 1 account ready")).toBeTruthy());
    expect(screen.getByText("Down")).toBeTruthy();
    expect(screen.getByText(/1 blocked/i)).toBeTruthy();
  });

  it("renders Failover & combos link to /routing, uptime_pct, Antigravity stats, free lane Models link, and custom bridge row", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string) => {
        if (path === "/api/admin/providers") {
          return jsonReply(200, [
            {
              ...makeProvider({
                id: "gemini",
                kind: "gemini",
                display: "Gemini Web",
                stats_24h: { requests: 100, errors: 1, success_rate: 0.99, ttft_p50_ms: 800 },
              }),
              stats_24h: {
                requests: 100,
                errors: 1,
                success_rate: 0.99,
                ttft_p50_ms: 800,
                uptime_pct: 99.8,
              },
            },
            makeProvider({ id: "free", kind: "free", display: "Free lane", accounts_total: 0, models: 12 }),
            {
              ...makeProvider({ id: "antigravity", kind: "antigravity", display: "Antigravity" }),
              antigravity: { switches_24h: 3, weekly_left_pct: 74, reserve: 5 },
            },
            {
              ...makeProvider({
                id: "nexa",
                kind: "openai-compat",
                display: "Nexa",
                removable: true,
                models: 14,
              }),
              base_url: "https://api.nexa.dev/v1",
              unknown_models: "passthrough",
            },
          ]);
        }
        return jsonReply(200, []);
      }),
    );

    renderProviders();
    await waitFor(() => expect(screen.getByText("Gemini Web")).toBeTruthy());

    const routingLink = screen.getByRole("link", { name: /Failover & combos/i });
    expect(routingLink.getAttribute("href")).toBe("/routing");
    expect(screen.getByText("99.8% uptime")).toBeTruthy();
    expect(screen.getByText("Switches")).toBeTruthy();
    expect(screen.getByText("74%")).toBeTruthy();
    expect(screen.getByText("5%")).toBeTruthy();
    expect(screen.getByRole("link", { name: "Models" }).getAttribute("href")).toBe("/models");
    expect(screen.getByRole("button", { name: /Custom bridge/i })).toBeTruthy();
  });

  it("renders provider avatars on custom and built-in cards and opens Configure when clicked", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string) => {
        if (path === "/api/admin/providers") {
          return jsonReply(200, [
            makeProvider({
              id: "gemini",
              kind: "gemini",
              display: "Gemini Web",
              profile: { avatar: "neko", color: "#FFB86B", image_url: null },
            }),
            {
              ...makeProvider({
                id: "nexa",
                kind: "openai-compat",
                display: "Nexa",
                removable: true,
                models: 14,
                profile: { avatar: "kitsune", color: "#FF7A45", image_url: null },
              }),
              base_url: "https://api.nexa.dev/v1",
            },
          ]);
        }
        return jsonReply(200, []);
      }),
    );

    const { container } = renderProviders();
    await waitFor(() => expect(screen.getByText("Nexa")).toBeTruthy());

    expect(container.querySelector('svg[data-avatar="neko"]')).toBeTruthy();
    expect(container.querySelector('svg[data-avatar="kitsune"]')).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Configure Nexa avatar" }));
    expect(await screen.findByRole("heading", { name: "Configure Nexa" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Close" }));

    fireEvent.click(screen.getByRole("button", { name: "Configure Gemini Web avatar" }));
    expect(await screen.findByRole("heading", { name: "Configure Gemini Web" })).toBeTruthy();
  });
});
