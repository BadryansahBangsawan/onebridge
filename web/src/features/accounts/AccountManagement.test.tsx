import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  RouterProvider,
} from "@tanstack/react-router";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { Account, Capabilities } from "../../lib/api";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { ShellContext } from "../shell/ShellContext";
import { AccountActionsDialog } from "./AccountActionsDialog";
import { AccountCard } from "./AccountCard";
import { AccountsPage } from "./AccountsPage";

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

function makeAccount(id: string, name: string, provider = "gemini"): Account {
  return {
    id,
    provider,
    name,
    label: "",
    group: "pro",
    plan: "",
    priority: 1,
    status: "active",
    status_reason: "",
    quota: [],
    details: {},
    proxy_url_set: false,
    secret_hint: "1234",
    created_at_ms: 1700000000000,
  };
}

const CAPS: Capabilities = {
  browser_login: true,
  version: "0.1.3",
  auth: "loopback",
  api_base: "http://127.0.0.1:20199/v1",
};

describe("AccountActionsDialog", () => {
  it("clears previous probe status when opened for a different account", async () => {
    const a1 = makeAccount("a1", "Alpha");
    const a2 = makeAccount("a2", "Beta");
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string) => {
        if (path === "/api/admin/accounts/a1/probe") return jsonReply(200, a1);
        return jsonReply(404);
      }),
    );

    const qc = new QueryClient({
      defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
    });
    const { rerender } = render(
      <QueryClientProvider client={qc}>
        <AccountActionsDialog account={a1} onClose={() => {}} onDelete={() => {}} />
      </QueryClientProvider>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Refresh quota" }));
    await waitFor(() => expect(screen.getByText(/Quota and models refreshed/i)).toBeTruthy());

    rerender(
      <QueryClientProvider client={qc}>
        <AccountActionsDialog account={a2} onClose={() => {}} onDelete={() => {}} />
      </QueryClientProvider>,
    );

    await waitFor(() => expect(screen.queryByText(/Quota and models refreshed/i)).toBeNull());
  });

  it("offers Unlock account for quarantined accounts and patches status active", async () => {
    const quarantined: Account = { ...makeAccount("a-q", "BannedOne"), status: "quarantined" };
    let patchBody: Record<string, unknown> | null = null;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/accounts/a-q" && init?.method === "PATCH") {
          patchBody = JSON.parse(String(init.body)) as Record<string, unknown>;
          return jsonReply(200, { ...quarantined, status: "active" });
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
        <AccountActionsDialog account={quarantined} onClose={onClose} onDelete={() => {}} />
      </QueryClientProvider>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Unlock account" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(patchBody).toEqual({ status: "active" });
  });

  it("rotates Gemini cookies now via POST /api/admin/accounts/{id}/rotate and shows status", async () => {
    const gem = makeAccount("a-gem", "GemMain", "gemini");
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/accounts/a-gem/rotate" && init?.method === "POST") {
          return jsonReply(200, gem);
        }
        return jsonReply(404);
      }),
    );

    const qc = new QueryClient({
      defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
    });
    const { rerender } = render(
      <QueryClientProvider client={qc}>
        <AccountActionsDialog account={gem} onClose={() => {}} onDelete={() => {}} />
      </QueryClientProvider>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Rotate cookies now" }));
    await waitFor(() => expect(screen.getByText(/Cookies rotated/i)).toBeTruthy());

    // Non-Gemini accounts do not show Rotate cookies now.
    rerender(
      <QueryClientProvider client={qc}>
        <AccountActionsDialog
          account={makeAccount("a-fp", "fp1", "freepi")}
          onClose={() => {}}
          onDelete={() => {}}
        />
      </QueryClientProvider>,
    );
    expect(screen.queryByRole("button", { name: "Rotate cookies now" })).toBeNull();
  });

  it("lets Command Code accounts choose models from the provider catalog and saves via PATCH models", async () => {
    const ccAcc: Account = {
      ...makeAccount("a-cc", "cc-main", "commandcode"),
      details: { models: ["z-ai/glm-5.3-flash"] },
    };
    const patches: unknown[] = [];
    let failNext = true;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/models?provider=commandcode") {
          return jsonReply(200, [
            {
              id: "commandcode/z-ai/glm-5.3-flash",
              provider: "commandcode",
              upstream_id: "z-ai/glm-5.3-flash",
              display: "GLM 5.3 Flash",
              caps: null,
              status: "ok",
              new: false,
              gone: false,
              last_seen_ms: 1,
            },
            {
              id: "commandcode/deepseek/deepseek-v4-pro",
              provider: "commandcode",
              upstream_id: "deepseek/deepseek-v4-pro",
              display: "DeepSeek V4 Pro",
              caps: null,
              status: "ok",
              new: false,
              gone: false,
              last_seen_ms: 1,
            },
          ]);
        }
        if (path === "/api/admin/accounts/a-cc" && init?.method === "PATCH") {
          const body = JSON.parse(String(init.body));
          patches.push(body);
          if (failNext) {
            failNext = false;
            return jsonReply(400, { error: { code: "unknown_model", message: "Model not in catalog" } });
          }
          return jsonReply(200, { ...ccAcc, details: { models: body.models } });
        }
        return jsonReply(404);
      }),
    );

    const qc = new QueryClient({
      defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
    });
    render(
      <QueryClientProvider client={qc}>
        <AccountActionsDialog account={ccAcc} onClose={() => {}} onDelete={() => {}} />
      </QueryClientProvider>,
    );

    fireEvent.click(screen.getByRole("button", { name: /Choose models/i }));
    const glmBox = (await screen.findByLabelText(/GLM 5\.3 Flash/i)) as HTMLInputElement;
    const dsBox = (await screen.findByLabelText(/DeepSeek V4 Pro/i)) as HTMLInputElement;
    expect(glmBox.checked).toBe(true);
    expect(dsBox.checked).toBe(false);

    fireEvent.click(dsBox);
    expect(dsBox.checked).toBe(true);

    // First attempt fails (unknown_model) — selection is preserved and alert shows.
    fireEvent.click(screen.getByRole("button", { name: "Save models" }));
    await waitFor(() => expect(screen.getByRole("alert").textContent).toMatch(/Model not in catalog/));
    expect(dsBox.checked).toBe(true);

    // Second attempt succeeds with both models selected.
    fireEvent.click(screen.getByRole("button", { name: "Save models" }));
    await waitFor(() => expect(screen.getByRole("status").textContent).toMatch(/Models updated/i));
    expect(patches.at(-1)).toEqual({
      models: ["z-ai/glm-5.3-flash", "deepseek/deepseek-v4-pro"],
    });
  });

  it("toggles per-account Report ads for FreePi inside AccountActionsDialog", async () => {
    const fpAcc: Account = {
      ...makeAccount("a-fp", "fp-1", "freepi"),
      details: { auto_ad: false },
    };
    let patchBody: unknown = null;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/accounts/a-fp" && init?.method === "PATCH") {
          patchBody = JSON.parse(String(init.body));
          return jsonReply(200, { ...fpAcc, details: { auto_ad: true } });
        }
        return jsonReply(404);
      }),
    );

    const qc = new QueryClient({
      defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
    });
    render(
      <QueryClientProvider client={qc}>
        <AccountActionsDialog account={fpAcc} onClose={() => {}} onDelete={() => {}} />
      </QueryClientProvider>,
    );

    const toggle = screen.getByRole("switch", { name: /Report ads/i });
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    fireEvent.click(toggle);
    await waitFor(() => expect(patchBody).toEqual({ auto_ad: true }));
    await waitFor(() => expect(toggle.getAttribute("aria-checked")).toBe("true"));
  });

  it("offers Log in again for login-flow accounts and invokes onRelogin with the account", () => {
    const gem = makeAccount("a-gem", "GemMain", "gemini");
    const onRelogin = vi.fn();
    const onClose = vi.fn();
    const qc = new QueryClient({
      defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
    });

    render(
      <QueryClientProvider client={qc}>
        <AccountActionsDialog account={gem} onClose={onClose} onDelete={() => {}} onRelogin={onRelogin} />
      </QueryClientProvider>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Log in again" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onRelogin).toHaveBeenCalledWith(gem);
  });

  it("never offers Command Code the sign-in that cannot finish: its key is replaced instead", () => {
    const cc = makeAccount("a-cc", "CCMain", "commandcode");
    const onRelogin = vi.fn();
    const qc = new QueryClient({
      defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
    });

    render(
      <QueryClientProvider client={qc}>
        <AccountActionsDialog account={cc} onClose={() => {}} onDelete={() => {}} onRelogin={onRelogin} />
      </QueryClientProvider>,
    );

    expect(screen.queryByRole("button", { name: "Log in again" })).toBeNull();
    expect(onRelogin).not.toHaveBeenCalled();
  });

  it("changes per-account egress route via PATCH /api/admin/accounts/{id} and sends null for Provider default", async () => {
    const acc: Account = { ...makeAccount("a-route", "RouteAcc", "gemini"), egress_route: "mac-tunnel" };
    const patches: Record<string, unknown>[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/egress/routes") {
          return jsonReply(200, [
            {
              id: "direct",
              name: "Direct",
              kind: "direct",
              status: "ok",
              exit_ip_hint: "1.2.3.x",
              handshake_ms: 42,
              checked_at: 1700000000000,
              error: null,
              proxy_url_hint: null,
              used_by: [],
            },
            {
              id: "mac-tunnel",
              name: "Mac tunnel",
              kind: "tunnel",
              status: "ok",
              exit_ip_hint: "5.6.7.x",
              handshake_ms: 110,
              checked_at: 1700000000000,
              error: null,
              proxy_url_hint: null,
              used_by: [],
            },
          ]);
        }
        if (path === "/api/admin/accounts/a-route" && init?.method === "PATCH") {
          const body = JSON.parse(String(init.body)) as Record<string, unknown>;
          patches.push(body);
          return jsonReply(200, { ...acc, egress_route: body.egress_route as string | null });
        }
        return jsonReply(404);
      }),
    );

    const qc = new QueryClient({
      defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
    });
    render(
      <QueryClientProvider client={qc}>
        <AccountActionsDialog account={acc} onClose={() => {}} onDelete={() => {}} />
      </QueryClientProvider>,
    );

    const select = (await screen.findByLabelText("Route")) as HTMLSelectElement;
    await waitFor(() => expect(screen.getByRole("option", { name: "Mac tunnel" })).toBeTruthy());
    expect(select.value).toBe("mac-tunnel");

    // Switch to Direct.
    fireEvent.change(select, { target: { value: "direct" } });
    await waitFor(() => expect(patches[0]).toEqual({ egress_route: "direct" }));

    // Switch to Provider default -> sends null.
    fireEvent.change(select, { target: { value: "" } });
    await waitFor(() => expect(patches[1]).toEqual({ egress_route: null }));
    await waitFor(() => expect(screen.getByRole("status").textContent).toMatch(/provider default/i));
  });
});

describe("AccountCard", () => {
  it("shows cooldown countdown and cooldown_reason for cooling and active per-model cooldowns", () => {
    const now = 1_700_000_000_000;
    const coolingAcc: Account = {
      ...makeAccount("a-cool", "CoolAcc", "gemini"),
      status: "cooling",
      cooldown_until_ms: now + 185_000,
      cooldown_reason: "rate_limited",
    };
    const { rerender } = render(
      <AccountCard account={coolingAcc} selected={false} onSelect={() => {}} onManage={() => {}} now={now} />,
    );
    expect(screen.getByText("3 m")).toBeTruthy();
    expect(screen.getByText("rate limited").getAttribute("title")).toBe("rate_limited");

    const perModelCooling: Account = {
      ...makeAccount("a-model-cool", "ActiveCool", "freepi"),
      status: "active",
      cooldown_until_ms: now + 45_000,
      cooldown_reason: "model_at_capacity",
    };
    rerender(
      <AccountCard
        account={perModelCooling}
        selected={false}
        onSelect={() => {}}
        onManage={() => {}}
        now={now}
      />,
    );
    expect(screen.getByText("45 s")).toBeTruthy();
    expect(screen.getByText("model at capacity")).toBeTruthy();
  });

  it("renders FreePi token expiry and interactive Report ads toggle on the card", () => {
    const now = 1_700_000_000_000;
    const onToggleAutoAd = vi.fn();
    const freepiAcc: Account = {
      ...makeAccount("a-fp", "fp-1", "freepi"),
      details: {
        handle: "alice",
        tier: "pro",
        credits: 42,
        in_flight: 1,
        token_expires_ms: now + 7_200_000,
        auto_ad: true,
      },
    };
    render(
      <AccountCard
        account={freepiAcc}
        selected={false}
        onSelect={() => {}}
        onManage={() => {}}
        onToggleAutoAd={onToggleAutoAd}
        now={now}
      />,
    );
    expect(screen.getByText("Token expires")).toBeTruthy();
    expect(screen.getByText("2 h 0 m")).toBeTruthy();
    const sw = screen.getByRole("switch", { name: /Report ads for fp-1/i });
    expect(sw.getAttribute("aria-checked")).toBe("true");
    fireEvent.click(sw);
    expect(onToggleAutoAd).toHaveBeenCalledWith(false);
  });

  it("shows Expired pill and kind-appropriate recovery action (Log in for login-flow, Update key for Command Code and openai-compat)", () => {
    const now = 1_700_000_000_000;
    const onRelogin = vi.fn();
    const expiredFc: Account = {
      ...makeAccount("a-fc", "fc-main", "freepi"),
      status: "expired",
      status_reason: "",
    };
    const { rerender } = render(
      <AccountCard
        account={expiredFc}
        providerKind="freepi"
        selected={false}
        onSelect={() => {}}
        onManage={() => {}}
        onRelogin={onRelogin}
        now={now}
      />,
    );
    expect(screen.getAllByText("Expired").length).toBeGreaterThan(0);
    expect(screen.getByText(/Session expired · needs login/i)).toBeTruthy();
    expect(screen.queryByText("No reset scheduled")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Re-login" }));
    expect(onRelogin).toHaveBeenCalledTimes(1);

    // Custom openai-compat whose provider id happens to be "freepi" must never get Re-login.
    rerender(
      <AccountCard
        account={expiredFc}
        providerKind="openai-compat"
        selected={false}
        onSelect={() => {}}
        onManage={() => {}}
        onRelogin={onRelogin}
        now={now}
      />,
    );
    expect(screen.queryByRole("button", { name: "Re-login" })).toBeNull();
    expect(screen.getByRole("button", { name: "Update key" })).toBeTruthy();
    expect(screen.getByText(/API key expired or rejected/i)).toBeTruthy();

    // Command Code is API-key only: expired account offers Update key, never Re-login.
    const expiredCc: Account = {
      ...makeAccount("a-cc-exp", "cc-1", "commandcode"),
      status: "expired",
      status_reason: "",
    };
    rerender(
      <AccountCard
        account={expiredCc}
        providerKind="commandcode"
        selected={false}
        onSelect={() => {}}
        onManage={() => {}}
        onRelogin={onRelogin}
        now={now}
      />,
    );
    expect(screen.queryByRole("button", { name: "Re-login" })).toBeNull();
    expect(screen.getByRole("button", { name: "Update key" })).toBeTruthy();
    expect(screen.getByText(/API key expired or rejected/i)).toBeTruthy();
  });

  it("reads a code-like status reason in words and keeps the raw code in the title", () => {
    const now = 1_700_000_000_000;
    const refused: Account = {
      ...makeAccount("a-cc-plan", "cc-go", "commandcode"),
      status: "expired",
      status_reason: "plan_not_supported",
    };
    const { rerender } = render(
      <AccountCard
        account={refused}
        providerKind="commandcode"
        selected={false}
        onSelect={() => {}}
        onManage={() => {}}
        onRelogin={() => {}}
        now={now}
      />,
    );
    const plan = screen.getByText("This plan works only inside Command Code. Needs GOAT or above.");
    expect(plan.getAttribute("title")).toBe("plan_not_supported");
    expect(screen.queryByText("plan_not_supported")).toBeNull();

    // Another code-like reason reads in words too.
    rerender(
      <AccountCard
        account={{ ...refused, status: "paused", status_reason: "rate_limit_error" }}
        providerKind="commandcode"
        selected={false}
        onSelect={() => {}}
        onManage={() => {}}
        now={now}
      />,
    );
    expect(screen.getByText("rate limited")).toBeTruthy();

    // A human-written reason is shown as written.
    rerender(
      <AccountCard
        account={{ ...refused, status: "paused", status_reason: "Paused by staff" }}
        providerKind="commandcode"
        selected={false}
        onSelect={() => {}}
        onManage={() => {}}
        now={now}
      />,
    );
    expect(screen.getByText("Paused by staff")).toBeTruthy();
  });

  it("keeps Active pill with informational Cooling (model) note for per-model cooldowns, and offers Resume for paused accounts", () => {
    const now = 1_700_000_000_000;
    const coolingAcc: Account = {
      ...makeAccount("a-cool-2", "Cool2", "gemini"),
      status: "active",
      cooldown_until_ms: now + 30_000,
      cooldown_reason: "rate_limited",
    };
    const { rerender } = render(
      <AccountCard account={coolingAcc} selected={false} onSelect={() => {}} onManage={() => {}} now={now} />,
    );
    expect(screen.getAllByText("Active").length).toBeGreaterThan(0);
    expect(screen.queryByText("Cooling down")).toBeNull();
    expect(screen.getByText(/One model cooling/i)).toBeTruthy();
    expect(screen.getByText("rate limited")).toBeTruthy();

    rerender(
      <AccountCard
        account={{ ...coolingAcc, cooldown_model: "glm-5.4", cooldown_reason: "model_requires_credits" }}
        selected={false}
        onSelect={() => {}}
        onManage={() => {}}
        now={now}
      />,
    );
    expect(screen.getByText(/glm-5\.4 cooling/)).toBeTruthy();
    expect(screen.getByText("needs credits").getAttribute("title")).toBe("model_requires_credits");
    expect(screen.queryByText("model_requires_credits")).toBeNull();

    const onResume = vi.fn();
    const pausedAcc: Account = {
      ...makeAccount("a-paused", "PausedOne", "freepi"),
      status: "paused",
      status_reason: "",
    };
    rerender(
      <AccountCard
        account={pausedAcc}
        selected={false}
        onSelect={() => {}}
        onManage={() => {}}
        onResume={onResume}
        now={now}
      />,
    );
    expect(screen.getByText(/Paused · not serving requests/i)).toBeTruthy();
    expect(screen.queryByText("No reset scheduled")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Resume" }));
    expect(onResume).toHaveBeenCalledTimes(1);
  });
});

describe("ConfirmDialog", () => {
  it("clears a previous failure error when reopened", async () => {
    const onConfirm = vi.fn().mockRejectedValueOnce(new Error("boom")).mockResolvedValueOnce(undefined);
    const { rerender } = render(
      <ConfirmDialog
        open
        onClose={() => {}}
        title="Delete account"
        confirmLabel="Delete account"
        body="Delete Alpha?"
        onConfirm={onConfirm}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Delete account" }));
    await waitFor(() => expect(screen.getByRole("alert").textContent).toMatch(/boom/));

    rerender(
      <ConfirmDialog
        open={false}
        onClose={() => {}}
        title="Delete account"
        confirmLabel="Delete account"
        body="Delete Beta?"
        onConfirm={onConfirm}
      />,
    );
    rerender(
      <ConfirmDialog
        open
        onClose={() => {}}
        title="Delete account"
        confirmLabel="Delete account"
        body="Delete Beta?"
        onConfirm={onConfirm}
      />,
    );

    expect(screen.queryByRole("alert")).toBeNull();
  });
});

function renderAccountsPage({
  initialEntry = "/accounts",
  caps = CAPS,
}: {
  initialEntry?: string;
  caps?: Capabilities;
} = {}) {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  const rootRoute = createRootRoute();
  const accountsRoute = createRoute({
    getParentRoute: () => rootRoute,
    path: "/accounts",
    validateSearch: (search: Record<string, unknown>) => search,
    component: () => (
      <ShellContext.Provider value={{ caps, stream: "live", openDrawer: () => {}, openCommand: () => {} }}>
        <AccountsPage />
      </ShellContext.Provider>
    ),
  });
  const elsewhereRoute = createRoute({
    getParentRoute: () => rootRoute,
    path: "/elsewhere",
    component: () => <div>Elsewhere</div>,
  });
  const router = createRouter({
    routeTree: rootRoute.addChildren([accountsRoute, elsewhereRoute]),
    history: createMemoryHistory({ initialEntries: [initialEntry] }),
  });
  render(
    <QueryClientProvider client={qc}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  );
  return { qc, router };
}

describe("AccountsPage", () => {
  it("hides the mobile filter toggle when there are no accounts", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string) => {
        if (path === "/api/admin/accounts") return jsonReply(200, []);
        if (path === "/api/admin/providers") return jsonReply(200, []);
        return jsonReply(404);
      }),
    );

    renderAccountsPage();

    await waitFor(() => expect(screen.getByText("No accounts yet")).toBeTruthy());
    expect(screen.queryByRole("button", { name: "Filter accounts" })).toBeNull();
  });

  it("removes a single-deleted account from the bulk selection toolbar", async () => {
    let list = [makeAccount("a1", "Alpha"), makeAccount("a2", "Beta")];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/accounts") return jsonReply(200, list);
        if (path === "/api/admin/accounts/a1" && init?.method === "DELETE") {
          list = list.filter((a) => a.id !== "a1");
          return jsonReply(204);
        }
        if (path === "/api/admin/providers") return jsonReply(200, []);
        return jsonReply(404);
      }),
    );

    renderAccountsPage();

    await waitFor(() => expect(screen.getByText("Alpha")).toBeTruthy());
    fireEvent.click(screen.getByLabelText("Select Alpha"));
    expect(screen.getByText("1 selected")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Actions for Alpha" }));
    const deleteBtns = screen.getAllByRole("button", { name: "Delete account" });
    const firstDelete = deleteBtns[0];
    expect(firstDelete).toBeDefined();
    if (firstDelete) fireEvent.click(firstDelete);
    const confirmDelete = screen.getAllByRole("button", { name: "Delete account" }).at(-1);
    expect(confirmDelete).toBeDefined();
    if (confirmDelete) fireEvent.click(confirmDelete);

    await waitFor(() => expect(screen.queryByText("1 selected")).toBeNull());
  });

  it("shows which host received the account after AddAccountDialog completes", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/accounts") return jsonReply(200, []);
        if (path === "/api/admin/providers") {
          return jsonReply(200, [
            {
              id: "commandcode",
              kind: "commandcode",
              display: "Command Code",
              enabled: true,
              health: "idle",
              accounts_ready: 0,
              accounts_total: 0,
              models: 0,
              endpoint: "/p/commandcode/v1",
              strategy: "priority",
              gates: { rpm: 0, concurrency: 4, queue_wait_ms: 30000, min_interval_ms: 0 },
              settings: {},
              removable: false,
            },
          ]);
        }
        if (path === "/api/admin/peers") {
          return jsonReply(200, [
            {
              id: "peer-bb",
              name: "bbserver",
              url: "https://onebridge.badry.engineer",
              admin_key_hint: "9999",
              cf_client_id_set: false,
              status: "ok",
            },
          ]);
        }
        if (path === "/api/admin/peers/peer-bb/accounts" && init?.method === "POST") {
          return jsonReply(201, makeAccount("a-bb", "cc-bb", "commandcode"));
        }
        return jsonReply(404);
      }),
    );

    renderAccountsPage({ caps: { ...CAPS, host_name: "mac" } });

    await waitFor(() => expect(screen.getByText("No accounts yet")).toBeTruthy());
    const openBtn = screen.getAllByRole("button", { name: "Add account" })[0];
    expect(openBtn).toBeDefined();
    if (openBtn) fireEvent.click(openBtn);
    const hostSelect = await screen.findByLabelText("Add to");
    fireEvent.change(hostSelect, { target: { value: "peer-bb" } });
    fireEvent.click(screen.getByRole("button", { name: "Command Code" }));
    fireEvent.change(screen.getByLabelText("API key"), { target: { value: "user_valid123" } });
    fireEvent.change(screen.getByLabelText(/Account name/i), { target: { value: "cc-bb" } });
    const submitBtn = screen.getAllByRole("button", { name: "Add account" }).at(-1);
    expect(submitBtn).toBeDefined();
    if (submitBtn) fireEvent.click(submitBtn);

    await waitFor(() => expect(screen.getByRole("status").textContent).toMatch(/added to bbserver/i));
  });

  it("resumes a paused account directly from its card on AccountsPage", async () => {
    let patchBody: Record<string, unknown> | null = null;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/accounts") {
          return jsonReply(200, [{ ...makeAccount("a-p", "PausedFC", "freepi"), status: "paused" }]);
        }
        if (path === "/api/admin/providers") return jsonReply(200, []);
        if (path === "/api/admin/accounts/a-p" && init?.method === "PATCH") {
          patchBody = JSON.parse(String(init.body)) as Record<string, unknown>;
          return jsonReply(200, { ...makeAccount("a-p", "PausedFC", "freepi"), status: "active" });
        }
        return jsonReply(404);
      }),
    );

    renderAccountsPage();

    await waitFor(() => expect(screen.getByText("PausedFC")).toBeTruthy());
    fireEvent.click(screen.getByRole("button", { name: "Resume" }));
    await waitFor(() => expect(patchBody).toEqual({ status: "active" }));
  });

  it("maps account provider id to provider kind on AccountsPage so an openai-compat instance named freepi never gets Log in", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string) => {
        if (path === "/api/admin/accounts") {
          return jsonReply(200, [{ ...makeAccount("a-cust", "CustomFC", "freepi"), status: "expired" }]);
        }
        if (path === "/api/admin/providers") {
          return jsonReply(200, [
            {
              id: "freepi",
              kind: "openai-compat",
              display: "Custom Proxy",
              enabled: true,
              health: "down",
              accounts_ready: 0,
              accounts_blocked: 1,
              accounts_disabled: 0,
              accounts_total: 1,
              models: 1,
              endpoint: "/p/freepi/v1",
              strategy: "rotate",
              gates: { rpm: 0, concurrency: 2, queue_wait_ms: 30000, min_interval_ms: 0 },
              settings: {},
              removable: true,
            },
          ]);
        }
        return jsonReply(404);
      }),
    );

    renderAccountsPage();

    await waitFor(() => expect(screen.getByRole("button", { name: "Update key" })).toBeTruthy());
    expect(screen.queryByRole("button", { name: "Re-login" })).toBeNull();
  });

  it("shows header counts pill and supports bulk Priority setting via PATCH", async () => {
    let priorityPatch: Record<string, unknown> | null = null;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/accounts") {
          return jsonReply(200, [
            makeAccount("a1", "Alpha"),
            { ...makeAccount("a2", "Beta"), status: "expired" },
          ]);
        }
        if (path === "/api/admin/providers") return jsonReply(200, []);
        if (path === "/api/admin/accounts/a1" && init?.method === "PATCH") {
          priorityPatch = JSON.parse(String(init.body)) as Record<string, unknown>;
          return jsonReply(200, { ...makeAccount("a1", "Alpha"), priority: 5 });
        }
        return jsonReply(404);
      }),
    );

    renderAccountsPage();

    await waitFor(() => expect(screen.getByLabelText("Select Alpha")).toBeTruthy());
    expect(screen.queryByText(/2 total · 1 ready/i)).toBeNull();
    expect(screen.queryByText(/1 need action/i)).toBeNull();

    fireEvent.click(screen.getByLabelText("Select Alpha"));
    fireEvent.click(screen.getByRole("button", { name: "Priority" }));
    fireEvent.change(screen.getByLabelText("Set:"), { target: { value: "5" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply" }));

    await waitFor(() => expect(priorityPatch).toEqual({ priority: 5 }));
  });

  it("selects every account in the current filter across pages with a tri-state checkbox", async () => {
    const list = Array.from({ length: 15 }, (_, i) =>
      makeAccount(`a${i + 1}`, `Account ${String(i + 1).padStart(2, "0")}`),
    );
    list[13] = { ...(list[13] as Account), status: "paused" };
    list[14] = { ...(list[14] as Account), status: "paused" };
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string) => {
        if (path === "/api/admin/accounts") return jsonReply(200, list);
        if (path === "/api/admin/providers") return jsonReply(200, []);
        return jsonReply(404);
      }),
    );
    renderAccountsPage();

    await waitFor(() => expect(screen.getByLabelText("Select Account 01")).toBeTruthy());
    const selectAll = screen.getByLabelText("Select all 15 accounts in this view") as HTMLInputElement;
    expect(selectAll.indeterminate).toBe(false);

    // Partial selection makes the select-all checkbox indeterminate.
    fireEvent.click(screen.getByLabelText("Select Account 01"));
    expect(selectAll.indeterminate).toBe(true);
    expect(selectAll.checked).toBe(false);

    // Select all covers the current filter across pages, not just the visible page.
    fireEvent.click(selectAll);
    expect(screen.getByText("15 of 15 selected")).toBeTruthy();
    expect(screen.getByText("15 selected")).toBeTruthy();
    expect(selectAll.checked).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: "Next page" }));
    expect((screen.getByLabelText("Select Account 13") as HTMLInputElement).checked).toBe(true);
    fireEvent.click(selectAll);
    expect(screen.queryByText("15 of 15 selected")).toBeNull();
    expect(screen.queryByText("15 selected")).toBeNull();

    // Filtering narrows select-all to the filtered set.
    fireEvent.change(screen.getByLabelText("Status"), { target: { value: "paused" } });
    await waitFor(() => expect(screen.getByLabelText("Select all 2 accounts in this view")).toBeTruthy());
  });

  it("keeps search, status and sort in the URL, clears search with a button, and survives reload and Back", async () => {
    const list = [
      makeAccount("b1", "Backup Alpha"),
      { ...makeAccount("b2", "Backup Beta"), status: "paused" as const },
      makeAccount("o1", "Other"),
    ];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string) => {
        if (path === "/api/admin/accounts") return jsonReply(200, list);
        if (path === "/api/admin/providers") return jsonReply(200, []);
        return jsonReply(404);
      }),
    );

    const { router } = renderAccountsPage();
    await waitFor(() => expect(screen.getByText("Backup Alpha")).toBeTruthy());
    const search = screen.getByLabelText("Search accounts") as HTMLInputElement;

    fireEvent.change(search, { target: { value: "Backup" } });
    await waitFor(() => expect(router.state.location.search).toMatchObject({ q: "Backup" }));
    expect(screen.getByRole("button", { name: "Clear search" })).toBeTruthy();

    fireEvent.change(screen.getByLabelText("Status"), { target: { value: "paused" } });
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({ q: "Backup", status: "paused" }),
    );
    fireEvent.change(screen.getByLabelText("Sort"), { target: { value: "name" } });
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({
        q: "Backup",
        status: "paused",
        sort: "name",
      }),
    );

    // Clear search keeps status and sort, and empties the field in one click.
    fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
    await waitFor(() => expect(search.value).toBe(""));
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({ status: "paused", sort: "name" }),
    );
    expect(router.state.location.search.q).toBeUndefined();

    // Reload: building the page from the current URL restores the filters.
    const saved = `${router.state.location.pathname}${router.state.location.searchStr}`;
    cleanup();
    const reloaded = renderAccountsPage({ initialEntry: saved });
    await waitFor(() => expect((screen.getByLabelText("Status") as HTMLSelectElement).value).toBe("paused"));
    expect((screen.getByLabelText("Sort") as HTMLSelectElement).value).toBe("name");
    expect(reloaded.router.state.location.search).toMatchObject({ status: "paused", sort: "name" });

    // Back from another page restores the URL filters.
    await reloaded.router.navigate({ to: "/elsewhere" as never });
    await waitFor(() => expect(screen.getByText("Elsewhere")).toBeTruthy());
    await reloaded.router.history.back();
    await waitFor(() => expect((screen.getByLabelText("Status") as HTMLSelectElement).value).toBe("paused"));
    expect((screen.getByLabelText("Sort") as HTMLSelectElement).value).toBe("name");
  });

  it("keeps typed search text and caret in the field before the URL catches up, then syncs outside changes", async () => {
    const list = [makeAccount("a1", "acmebackup-account-long"), makeAccount("a2", "Other")];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string) => {
        if (path === "/api/admin/accounts") return jsonReply(200, list);
        if (path === "/api/admin/providers") return jsonReply(200, []);
        return jsonReply(404);
      }),
    );

    const { router } = renderAccountsPage();
    await waitFor(() => expect(screen.getByText("acmebackup-account-long")).toBeTruthy());
    const search = screen.getByLabelText("Search accounts") as HTMLInputElement;

    // Fast typing: the field updates in the same render without waiting for the router.
    fireEvent.change(search, { target: { value: "acme" } });
    expect(search.value).toBe("acme");
    fireEvent.change(search, { target: { value: "acmeXYZ" } });
    expect(search.value).toBe("acmeXYZ");

    // Inserting at a caret in the middle of existing text keeps the typed text and caret.
    fireEvent.change(search, { target: { value: "acmebackup-account-long" } });
    search.setSelectionRange(4, 4);
    fireEvent.change(search, { target: { value: "acmeXYZbackup-account-long" } });
    expect(search.value).toBe("acmeXYZbackup-account-long");
    search.setSelectionRange(7, 7);
    expect(search.selectionStart).toBe(7);
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({ q: "acmeXYZbackup-account-long" }),
    );
    expect(search.value).toBe("acmeXYZbackup-account-long");

    // Clear search empties the field at once and drops q from the URL.
    fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
    expect(search.value).toBe("");
    await waitFor(() => expect(router.state.location.search.q).toBeUndefined());

    // A URL change from outside (a link or Back) replaces the field text.
    await router.navigate({ to: "/accounts" as never, search: { q: "Other" } as never });
    await waitFor(() => expect(search.value).toBe("Other"));
    await router.navigate({ to: "/elsewhere" as never });
    await waitFor(() => expect(screen.getByText("Elsewhere")).toBeTruthy());
    await router.history.back();
    await waitFor(() => expect(search.value).toBe("Other"));
  });

  it("runs bulk actions only on selected accounts in the current filter and keeps hidden selections", async () => {
    let list = [
      makeAccount("b1", "Backup One"),
      makeAccount("b2", "Backup Two"),
      makeAccount("b3", "Backup Three"),
      makeAccount("o1", "Other One"),
      { ...makeAccount("o2", "Other Two"), status: "paused" as const },
    ];
    const deleted: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/accounts") return jsonReply(200, list);
        if (path === "/api/admin/providers") return jsonReply(200, []);
        if (init?.method === "DELETE" && path.startsWith("/api/admin/accounts/")) {
          const id = path.split("/").pop() ?? "";
          deleted.push(id);
          list = list.filter((a) => a.id !== id);
          return jsonReply(204);
        }
        return jsonReply(404);
      }),
    );
    renderAccountsPage();
    await waitFor(() => expect(screen.getByLabelText("Select Backup One")).toBeTruthy());

    fireEvent.click(screen.getByLabelText("Select all 5 accounts in this view"));
    expect(screen.getByText("5 of 5 selected")).toBeTruthy();
    expect(screen.getByText("5 selected")).toBeTruthy();
    const toolbar = screen.getByRole("toolbar", { name: "Bulk actions" });
    expect(within(toolbar).getByRole("button", { name: "Resume" })).toBeTruthy();

    // Filter to the three Backup accounts: the bar, labels and Resume follow the visible selection.
    fireEvent.change(screen.getByLabelText("Search accounts"), { target: { value: "Backup" } });
    await waitFor(() => expect(screen.getByText("3 of 3 selected")).toBeTruthy());
    expect(screen.getByRole("toolbar", { name: "Bulk actions" })).toBeTruthy();
    expect(screen.getByText("3 selected")).toBeTruthy();
    expect(screen.queryByText("5 selected")).toBeNull();
    expect(within(toolbar).queryByRole("button", { name: "Resume" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Remove" }));
    expect(await screen.findByRole("heading", { name: "Delete 3 accounts" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Delete 3 accounts" }));

    await waitFor(() => expect(deleted.sort()).toEqual(["b1", "b2", "b3"]));
    await waitFor(() => expect(screen.queryByText("Backup One")).toBeNull());

    // Only the deleted ids left the selection; the hidden accounts are still selected.
    fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
    await waitFor(() => expect(screen.getByLabelText("Select Other One")).toBeTruthy());
    await waitFor(() => expect(screen.getByText("2 of 2 selected")).toBeTruthy());
    expect(screen.getByText("2 selected")).toBeTruthy();
    expect(
      within(screen.getByRole("toolbar", { name: "Bulk actions" })).getByRole("button", { name: "Resume" }),
    ).toBeTruthy();
  });

  it("hides the bulk bar when no selected account is in the current filter", async () => {
    const list = [makeAccount("a1", "Alpha"), makeAccount("b1", "Beta")];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string) => {
        if (path === "/api/admin/accounts") return jsonReply(200, list);
        if (path === "/api/admin/providers") return jsonReply(200, []);
        return jsonReply(404);
      }),
    );
    renderAccountsPage();
    await waitFor(() => expect(screen.getByLabelText("Select Alpha")).toBeTruthy());

    fireEvent.click(screen.getByLabelText("Select Alpha"));
    expect(screen.getByRole("toolbar", { name: "Bulk actions" })).toBeTruthy();

    fireEvent.change(screen.getByLabelText("Search accounts"), { target: { value: "Beta" } });
    await waitFor(() => expect(screen.getByText("Beta")).toBeTruthy());
    await waitFor(() => expect(screen.queryByRole("toolbar", { name: "Bulk actions" })).toBeNull());
    expect(screen.queryByText("1 selected")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
    await waitFor(() => expect(screen.getByRole("toolbar", { name: "Bulk actions" })).toBeTruthy());
    expect(screen.getByText("1 of 2 selected")).toBeTruthy();
    expect(screen.getByText("1 selected")).toBeTruthy();
  });

  it("reports a failed bulk action in the bar and leaves no unhandled rejection", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/accounts") return jsonReply(200, [makeAccount("a1", "Alpha")]);
        if (path === "/api/admin/providers") return jsonReply(200, []);
        if (init?.method === "PATCH") return jsonReply(500);
        return jsonReply(404);
      }),
    );
    renderAccountsPage();
    fireEvent.click(await screen.findByLabelText("Select Alpha"));
    fireEvent.click(screen.getByRole("button", { name: "Pause" }));
    expect(await screen.findByText("1 of 1 accounts could not be updated.")).toBeTruthy();
  });

  it("names a one-account bulk delete in the singular", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string) => {
        if (path === "/api/admin/accounts") {
          return jsonReply(200, [makeAccount("a1", "Alpha"), makeAccount("a2", "Beta")]);
        }
        if (path === "/api/admin/providers") return jsonReply(200, []);
        return jsonReply(404);
      }),
    );
    renderAccountsPage();
    await waitFor(() => expect(screen.getByLabelText("Select Alpha")).toBeTruthy());

    fireEvent.click(screen.getByLabelText("Select Alpha"));
    fireEvent.click(screen.getByRole("button", { name: "Remove" }));
    expect(await screen.findByRole("heading", { name: "Delete 1 account" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Delete 1 account" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    fireEvent.click(screen.getByLabelText("Select Beta"));
    fireEvent.click(screen.getByRole("button", { name: "Remove" }));
    expect(await screen.findByRole("heading", { name: "Delete 2 accounts" })).toBeTruthy();
  });
});
