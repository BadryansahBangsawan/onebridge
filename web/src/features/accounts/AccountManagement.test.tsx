import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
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
    expect(screen.getByText("rate_limited")).toBeTruthy();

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
    expect(screen.getByText("model_at_capacity")).toBeTruthy();
  });

  it("renders FreePi token expiry and read-only auto_ad in the details block", () => {
    const now = 1_700_000_000_000;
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
      <AccountCard account={freepiAcc} selected={false} onSelect={() => {}} onManage={() => {}} now={now} />,
    );
    expect(screen.getByText("Token expires")).toBeTruthy();
    expect(screen.getByText("2 h 0 m")).toBeTruthy();
    expect(screen.getByText("Auto-ad")).toBeTruthy();
    expect(screen.getByText("On")).toBeTruthy();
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

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ShellContext.Provider
          value={{ caps: CAPS, stream: "live", openDrawer: () => {}, openCommand: () => {} }}
        >
          <AccountsPage />
        </ShellContext.Provider>
      </QueryClientProvider>,
    );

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

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ShellContext.Provider
          value={{ caps: CAPS, stream: "live", openDrawer: () => {}, openCommand: () => {} }}
        >
          <AccountsPage />
        </ShellContext.Provider>
      </QueryClientProvider>,
    );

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

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ShellContext.Provider
          value={{
            caps: { ...CAPS, host_name: "mac" },
            stream: "live",
            openDrawer: () => {},
            openCommand: () => {},
          }}
        >
          <AccountsPage />
        </ShellContext.Provider>
      </QueryClientProvider>,
    );

    await waitFor(() => expect(screen.getByText("No accounts yet")).toBeTruthy());
    const openBtn = screen.getAllByRole("button", { name: "Add account" })[0];
    expect(openBtn).toBeDefined();
    if (openBtn) fireEvent.click(openBtn);
    const hostSelect = await screen.findByLabelText("Add to");
    fireEvent.change(hostSelect, { target: { value: "peer-bb" } });
    fireEvent.click(screen.getByRole("button", { name: "Command Code" }));
    fireEvent.change(screen.getByLabelText("API key"), { target: { value: "user_valid123" } });
    fireEvent.change(screen.getByLabelText(/^Name/i), { target: { value: "cc-bb" } });
    const submitBtn = screen.getAllByRole("button", { name: "Add account" }).at(-1);
    expect(submitBtn).toBeDefined();
    if (submitBtn) fireEvent.click(submitBtn);

    await waitFor(() => expect(screen.getByRole("status").textContent).toMatch(/added to bbserver/i));
  });
});
