import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { Account, Capabilities, Provider } from "../../lib/api";
import { ShellContext } from "../shell/ShellContext";
import { AddAccountDialog } from "./AddAccountDialog";

beforeAll(() => {
  // jsdom does not implement HTMLDialogElement.showModal/close natively.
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

function makeProvider(id: string, kind = id, display = id): Provider {
  return {
    id,
    kind,
    display,
    enabled: true,
    health: "idle",
    accounts_ready: 0,
    accounts_total: 0,
    models: 0,
    endpoint: `/p/${id}/v1`,
    strategy: "rotate",
    gates: { rpm: 0, concurrency: 2, queue_wait_ms: 30000, min_interval_ms: 0 },
    settings: {},
    removable: kind === "openai-compat",
  };
}

const DEFAULT_PROVIDERS: Provider[] = [
  makeProvider("freecode", "freecode", "FreeCode"),
  makeProvider("freepi", "freepi", "FreePi"),
  makeProvider("commandcode", "commandcode", "Command Code"),
  makeProvider("gemini", "gemini", "Gemini"),
  makeProvider("free", "free", "Free lane"),
];

function renderDialog({
  browserLogin = false,
  loginProviders,
  hostName = "mac",
  initialProvider,
  reloginAccount,
  onClose = vi.fn(),
  onAdded = vi.fn(),
  open = true,
  qc = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } }),
}: {
  browserLogin?: boolean;
  loginProviders?: string[];
  hostName?: string;
  initialProvider?: string;
  reloginAccount?: Account | null;
  onClose?: () => void;
  onAdded?: (info: {
    provider: string;
    hostName: string;
    targetPeer: string | null;
    reloginName?: string;
  }) => void;
  open?: boolean;
  qc?: QueryClient;
} = {}) {
  const caps: Capabilities = {
    browser_login: browserLogin,
    version: "0.1.4",
    auth: "loopback",
    api_base: "http://127.0.0.1:20199/v1",
    host_name: hostName,
    login_providers: loginProviders,
  };
  const view = render(
    <QueryClientProvider client={qc}>
      <ShellContext.Provider value={{ caps, stream: "live", openDrawer: () => {}, openCommand: () => {} }}>
        <AddAccountDialog
          open={open}
          initialProvider={initialProvider}
          reloginAccount={reloginAccount}
          onClose={onClose}
          onAdded={onAdded}
        />
      </ShellContext.Provider>
    </QueryClientProvider>,
  );
  return { ...view, onClose, onAdded, qc };
}

describe("AddAccountDialog", () => {
  it("hides unregistered antigravity and lists custom openai-compat providers separately", async () => {
    const providers = [...DEFAULT_PROVIDERS, makeProvider("nexa", "openai-compat", "Nexa")];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string) => {
        if (path === "/api/admin/providers") return jsonReply(200, providers);
        return jsonReply(404);
      }),
    );

    renderDialog();
    await waitFor(() => expect(screen.getByRole("button", { name: "Nexa" })).toBeTruthy());
    expect(screen.queryByRole("button", { name: "agy" })).toBeNull();
  });

  it("shows FreePi connect_url and confirm_code, keeps copy buttons independent, and auto-closes on done", async () => {
    const writeText = vi.fn(async () => {});
    vi.stubGlobal("navigator", { clipboard: { writeText } });

    let pollCount = 0;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers") return jsonReply(200, DEFAULT_PROVIDERS);
        if (path === "/api/admin/login/start" && init?.method === "POST") {
          return jsonReply(200, {
            id: "fp-1",
            provider: "freepi",
            flow: "connect_url",
            connect_url: "https://freepi.ai/connect#t=secret-token",
            confirm_code: "5D69-Z5SJ",
            message: null,
            user_code: null,
            verification_url: null,
            expires_at_ms: Date.now() + 300_000,
            interval_ms: 500,
          });
        }
        if (path === "/api/admin/login/fp-1") {
          pollCount += 1;
          return jsonReply(200, {
            id: "fp-1",
            state: pollCount === 1 ? "pending" : "done",
            account_id: pollCount === 1 ? undefined : "acc-1",
          });
        }
        return jsonReply(404);
      }),
    );

    const onClose = vi.fn();
    renderDialog({ onClose });
    fireEvent.click(screen.getByRole("button", { name: "FreePi" }));
    fireEvent.click(screen.getByRole("button", { name: "Sign in to FreePi" }));

    await waitFor(() => expect(screen.getByText("5D69-Z5SJ")).toBeTruthy());
    expect(screen.getByRole("link", { name: /Open sign-in link/i }).getAttribute("href")).toBe(
      "https://freepi.ai/connect#t=secret-token",
    );

    const copyCodeBtn = screen.getByRole("button", { name: /Copy confirmation code/i });
    const copyLinkBtn = screen.getByRole("button", { name: /Copy sign-in link/i });
    fireEvent.click(copyCodeBtn);
    await waitFor(() => expect(copyCodeBtn.textContent).toMatch(/Copied/));
    expect(copyLinkBtn.textContent).not.toMatch(/Copied/);

    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1), { timeout: 2000 });
  });

  it("shows freecode device_code and preserves user input with a clear message on failure", async () => {
    let pollCount = 0;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers") return jsonReply(200, DEFAULT_PROVIDERS);
        if (path === "/api/admin/login/start" && init?.method === "POST") {
          return jsonReply(200, {
            id: "fc-1",
            provider: "freecode",
            flow: "device_code",
            user_code: "BRAW2EDC",
            verification_url: "https://freecode.sh/activate?user_code=BRAW2EDC",
            confirm_code: null,
            connect_url: null,
            message: null,
            expires_at_ms: Date.now() + 300_000,
            interval_ms: 500,
          });
        }
        if (path === "/api/admin/login/fc-1") {
          pollCount += 1;
          if (pollCount === 1) return jsonReply(200, { id: "fc-1", state: "pending" });
          return jsonReply(200, {
            id: "fc-1",
            state: "failed",
            error: { code: "denied", message: "Access denied by user" },
          });
        }
        return jsonReply(404);
      }),
    );

    renderDialog();
    fireEvent.click(screen.getByRole("button", { name: "freecode" }));
    fireEvent.change(screen.getByLabelText(/Account name/i), { target: { value: "fc-work" } });
    fireEvent.change(screen.getByLabelText(/^Group/i), { target: { value: "team" } });
    fireEvent.click(screen.getByRole("button", { name: "Sign in to FreeCode" }));

    await waitFor(() => expect(screen.getByText("BRAW2EDC")).toBeTruthy());
    expect(screen.getByRole("link", { name: /Open verification page/i }).getAttribute("href")).toBe(
      "https://freecode.sh/activate?user_code=BRAW2EDC",
    );

    await waitFor(() => expect(screen.getByRole("alert").textContent).toMatch(/Access denied by user/), {
      timeout: 2000,
    });
    expect((screen.getByLabelText(/Account name/i) as HTMLInputElement).value).toBe("fc-work");
    expect((screen.getByLabelText(/^Group/i) as HTMLInputElement).value).toBe("team");
  });

  it("cancels on server, shows cancelled message, and preserves input on Cancel click", async () => {
    const cancelledIds: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers") return jsonReply(200, DEFAULT_PROVIDERS);
        if (path === "/api/admin/login/start" && init?.method === "POST") {
          return jsonReply(200, {
            id: "fp-cancel",
            provider: "freepi",
            flow: "connect_url",
            connect_url: "https://freepi.ai/connect#t=xyz",
            confirm_code: "ABCD-1234",
            expires_at_ms: Date.now() + 300_000,
            interval_ms: 5000,
          });
        }
        if (path === "/api/admin/login/fp-cancel" && init?.method === "DELETE") {
          cancelledIds.push("fp-cancel");
          return jsonReply(204);
        }
        if (path === "/api/admin/login/fp-cancel") {
          return jsonReply(200, { id: "fp-cancel", state: "pending" });
        }
        return jsonReply(404);
      }),
    );

    renderDialog();
    fireEvent.click(screen.getByRole("button", { name: "FreePi" }));
    fireEvent.change(screen.getByLabelText(/Account name/i), { target: { value: "fp-main" } });
    fireEvent.click(screen.getByRole("button", { name: "Sign in to FreePi" }));

    await waitFor(() => expect(screen.getByText("ABCD-1234")).toBeTruthy());
    fireEvent.click(screen.getByRole("button", { name: "Cancel sign-in" }));

    await waitFor(() => expect(cancelledIds).toEqual(["fp-cancel"]));
    await waitFor(() => expect(screen.getByText(/Sign-in was cancelled/i)).toBeTruthy());
    expect((screen.getByLabelText(/Account name/i) as HTMLInputElement).value).toBe("fp-main");
  });

  it("cancels an in-flight login session when the dialog is closed via Close button", async () => {
    const cancelledIds: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers") return jsonReply(200, DEFAULT_PROVIDERS);
        if (path === "/api/admin/login/start" && init?.method === "POST") {
          return jsonReply(200, {
            id: "gem-1",
            provider: "gemini",
            flow: "popup",
            message: "A Chrome window opened on the machine running OneBridge; finish signing in there.",
            expires_at_ms: Date.now() + 300_000,
            interval_ms: 5000,
          });
        }
        if (path === "/api/admin/login/gem-1" && init?.method === "DELETE") {
          cancelledIds.push("gem-1");
          return jsonReply(204);
        }
        if (path === "/api/admin/login/gem-1") {
          return jsonReply(200, { id: "gem-1", state: "pending" });
        }
        return jsonReply(404);
      }),
    );

    const onClose = vi.fn();
    renderDialog({ browserLogin: true, onClose });
    fireEvent.click(screen.getByRole("button", { name: /Launch browser/i }));

    await waitFor(() => expect(screen.getByText(/Waiting for the Chrome window/i)).toBeTruthy());
    fireEvent.click(screen.getByRole("button", { name: "Close" }));

    await waitFor(() => expect(cancelledIds).toEqual(["gem-1"]));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("disables Isolated browser when browser_login is false and normalizes JSON cookie paste", async () => {
    let submittedBody: Record<string, unknown> | null = null;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers") return jsonReply(200, DEFAULT_PROVIDERS);
        if (path === "/api/admin/accounts" && init?.method === "POST") {
          submittedBody = JSON.parse(String(init.body)) as Record<string, unknown>;
          return jsonReply(201, { id: "a1", provider: "gemini", name: "gem1" });
        }
        return jsonReply(404);
      }),
    );

    const onClose = vi.fn();
    renderDialog({ browserLogin: false, onClose });

    const browserOption = screen.getByRole("button", { name: /Isolated Chrome/i }) as HTMLButtonElement;
    expect(browserOption.disabled).toBe(true);

    const cookiesJson = JSON.stringify([
      { name: "SID", value: "s1" },
      { name: "SAPISID", value: "sap1" },
      { name: "__Secure-1PSID", value: "p1" },
      { name: "OSID", value: "o1" },
    ]);
    fireEvent.change(screen.getByLabelText("Cookies"), { target: { value: cookiesJson } });
    fireEvent.change(screen.getByLabelText(/Account name/i), { target: { value: "gem1" } });
    fireEvent.click(screen.getByRole("button", { name: "Add account" }));

    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(submittedBody).toMatchObject({
      provider: "gemini",
      name: "gem1",
      secret: "SID=s1; SAPISID=sap1; __Secure-1PSID=p1; OSID=o1",
    });
  });

  it("clears previous submission error when switching providers", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers") return jsonReply(200, DEFAULT_PROVIDERS);
        if (path === "/api/admin/accounts" && init?.method === "POST") {
          return jsonReply(400, {
            error: { code: "credential_rejected", message: "Key rejected by upstream" },
          });
        }
        return jsonReply(404);
      }),
    );

    renderDialog();
    fireEvent.click(screen.getByRole("button", { name: "Command Code" }));
    fireEvent.change(screen.getByLabelText("API key"), { target: { value: "user_badkey" } });
    fireEvent.change(screen.getByLabelText(/Account name/i), { target: { value: "cc1" } });
    fireEvent.click(screen.getByRole("button", { name: "Add account" }));

    await waitFor(() => expect(screen.getByRole("alert").textContent).toMatch(/Key rejected by upstream/));
    fireEvent.click(screen.getByRole("button", { name: "FreePi" }));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("shows expiry notice and keeps input when a login attempt expires", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers") return jsonReply(200, DEFAULT_PROVIDERS);
        if (path === "/api/admin/login/start" && init?.method === "POST") {
          return jsonReply(200, {
            id: "fc-exp",
            provider: "freecode",
            flow: "device_code",
            user_code: "EXPIRE01",
            verification_url: "https://freecode.sh/activate?user_code=EXPIRE01",
            expires_at_ms: Date.now() + 60_000,
            interval_ms: 500,
          });
        }
        if (path === "/api/admin/login/fc-exp") {
          return jsonReply(200, { id: "fc-exp", state: "expired" });
        }
        return jsonReply(404);
      }),
    );

    renderDialog();
    fireEvent.click(screen.getByRole("button", { name: "freecode" }));
    fireEvent.change(screen.getByLabelText(/Account name/i), { target: { value: "fc-exp-name" } });
    fireEvent.click(screen.getByRole("button", { name: "Sign in to FreeCode" }));

    await waitFor(() => expect(screen.getByRole("alert").textContent).toMatch(/This attempt expired/i));
    expect((screen.getByLabelText(/Account name/i) as HTMLInputElement).value).toBe("fc-exp-name");
  });

  it("shows antigravity when registered, validates Command Code keys inline, and supports Gemini popup when browser_login is true", async () => {
    const fetchMock = vi.fn(async (path: string, init?: RequestInit) => {
      if (path === "/api/admin/providers") {
        return jsonReply(200, [
          ...DEFAULT_PROVIDERS,
          makeProvider("antigravity", "antigravity", "Antigravity"),
        ]);
      }
      if (path === "/api/admin/login/start" && init?.method === "POST") {
        return jsonReply(200, {
          id: "gem-pop",
          provider: "gemini",
          flow: "popup",
          message: "A Chrome window opened on the machine running OneBridge; finish signing in there.",
          expires_at_ms: Date.now() + 300_000,
          interval_ms: 5000,
        });
      }
      if (path === "/api/admin/login/gem-pop") {
        return jsonReply(200, { id: "gem-pop", state: "pending" });
      }
      return jsonReply(404);
    });
    vi.stubGlobal("fetch", fetchMock);

    renderDialog({ browserLogin: true });
    await waitFor(() => expect(screen.getByRole("button", { name: "agy" })).toBeTruthy());

    // Command Code rejects non-user_ key inline without calling POST /api/admin/accounts and preserves input.
    fireEvent.click(screen.getByRole("button", { name: "Command Code" }));
    fireEvent.change(screen.getByLabelText("API key"), { target: { value: "sk-wrong" } });
    fireEvent.change(screen.getByLabelText(/Account name/i), { target: { value: "cc1" } });
    fireEvent.click(screen.getByRole("button", { name: "Add account" }));
    expect(screen.getByText(/Command Code API keys start with user_/i)).toBeTruthy();
    expect(screen.getByLabelText("API key").getAttribute("aria-invalid")).toBe("true");
    expect((screen.getByLabelText("API key") as HTMLInputElement).value).toBe("sk-wrong");
    expect(fetchMock.mock.calls.some(([p]) => p === "/api/admin/accounts")).toBe(false);

    // Gemini with browser_login: true starts popup flow and shows the server message once.
    fireEvent.click(screen.getByRole("button", { name: "Gemini" }));
    const launchBtn = screen.getByRole("button", { name: /Launch browser/i }) as HTMLButtonElement;
    expect(launchBtn.disabled).toBe(false);
    fireEvent.click(launchBtn);

    await waitFor(() =>
      expect(screen.getAllByText(/A Chrome window opened on the machine running OneBridge/i)).toHaveLength(1),
    );
  });

  it("hides the Add to host selector when no peers exist", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string) => {
        if (path === "/api/admin/providers") return jsonReply(200, DEFAULT_PROVIDERS);
        if (path === "/api/admin/peers") return jsonReply(200, []);
        return jsonReply(404);
      }),
    );

    renderDialog({ hostName: "mac" });
    await waitFor(() => expect(screen.getByRole("button", { name: "Gemini" })).toBeTruthy());
    expect(screen.queryByLabelText("Add to")).toBeNull();
  });

  it("shows Add to selector with local host and peers, sends target_peer, and reports target host on done", async () => {
    let startBody: Record<string, unknown> | null = null;
    let pollCount = 0;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers") return jsonReply(200, DEFAULT_PROVIDERS);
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
        if (path === "/api/admin/login/start" && init?.method === "POST") {
          startBody = JSON.parse(String(init.body)) as Record<string, unknown>;
          return jsonReply(200, {
            id: "gem-peer",
            provider: "gemini",
            flow: "popup",
            target_peer: "peer-bb",
            message: "Chrome opened on mac",
            expires_at_ms: Date.now() + 300_000,
            interval_ms: 500,
          });
        }
        if (path === "/api/admin/login/gem-peer") {
          pollCount += 1;
          return jsonReply(200, {
            id: "gem-peer",
            state: pollCount === 1 ? "pending" : "done",
            target_peer: "peer-bb",
            account_id: pollCount === 1 ? null : "acc-bb-1",
          });
        }
        return jsonReply(404);
      }),
    );

    const onClose = vi.fn();
    const onAdded = vi.fn();
    renderDialog({ browserLogin: true, hostName: "mac", onClose, onAdded });

    const hostSelect = (await screen.findByLabelText("Add to")) as HTMLSelectElement;
    expect(hostSelect.options[0]?.textContent).toBe("This host (mac)");
    expect(hostSelect.options[1]?.textContent).toContain("bbserver");

    fireEvent.change(hostSelect, { target: { value: "peer-bb" } });
    fireEvent.click(screen.getByRole("button", { name: /Launch browser/i }));

    await waitFor(() => expect(screen.getAllByText(/bbserver/i).length).toBeGreaterThan(0));
    expect(startBody).toMatchObject({ provider: "gemini", target_peer: "peer-bb" });

    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1), { timeout: 2000 });
    expect(onAdded).toHaveBeenCalledWith({
      provider: "gemini",
      hostName: "bbserver",
      targetPeer: "peer-bb",
    });
  });

  it("shows peer_unreachable and peer_rejected errors clearly and opens Proxy and egress on rejection", async () => {
    let attempt = 0;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers") return jsonReply(200, DEFAULT_PROVIDERS);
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
        if (path === "/api/admin/login/start" && init?.method === "POST") {
          attempt += 1;
          return jsonReply(200, {
            id: `gem-fail-${attempt}`,
            provider: "gemini",
            flow: "popup",
            target_peer: "peer-bb",
            message: "Chrome opened",
            expires_at_ms: Date.now() + 300_000,
            interval_ms: 500,
          });
        }
        if (path === "/api/admin/login/gem-fail-1") {
          return jsonReply(200, {
            id: "gem-fail-1",
            state: "failed",
            target_peer: "peer-bb",
            error: { code: "peer_unreachable", message: "Connection timed out to bbserver" },
          });
        }
        if (path === "/api/admin/login/gem-fail-2") {
          return jsonReply(200, {
            id: "gem-fail-2",
            state: "failed",
            target_peer: "peer-bb",
            error: {
              code: "peer_rejected",
              message: "Google rejected cookies from datacenter IP; try setting a proxy_url.",
            },
          });
        }
        return jsonReply(404);
      }),
    );

    renderDialog({ browserLogin: true, hostName: "mac" });
    const hostSelect = await screen.findByLabelText("Add to");
    fireEvent.change(hostSelect, { target: { value: "peer-bb" } });
    fireEvent.change(screen.getByLabelText(/Account name/i), { target: { value: "gem-bb" } });
    fireEvent.click(screen.getByRole("button", { name: /Launch browser/i }));

    await waitFor(() => expect(screen.getByRole("alert").textContent).toMatch(/Could not reach bbserver/i));
    expect(screen.getByRole("alert").textContent).toMatch(/Connection timed out to bbserver/i);
    expect((screen.getByLabelText(/Account name/i) as HTMLInputElement).value).toBe("gem-bb");

    fireEvent.click(screen.getByRole("button", { name: /Launch browser/i }));
    await waitFor(() => expect(screen.getByRole("alert").textContent).toMatch(/bbserver rejected/i));
    expect(screen.getByRole("alert").textContent).toMatch(/proxy_url/i);
    expect(screen.getByLabelText("Proxy URL")).toBeTruthy();
  });

  it("sends account_id in relogin mode and displays identity_mismatch clearly without closing", async () => {
    const existing: Account = {
      id: "acc-fp-42",
      provider: "freepi",
      name: "fp-alice",
      label: "Alice",
      group: "main",
      plan: "",
      priority: 1,
      status: "expired",
      status_reason: "token expired",
      quota: [],
      details: { handle: "alice" },
      proxy_url_set: false,
      secret_hint: "abcd",
      created_at_ms: 1700000000000,
    };
    let startBody: Record<string, unknown> | null = null;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers") return jsonReply(200, DEFAULT_PROVIDERS);
        if (path === "/api/admin/login/start" && init?.method === "POST") {
          startBody = JSON.parse(String(init.body)) as Record<string, unknown>;
          return jsonReply(200, {
            id: "fp-relogin-1",
            provider: "freepi",
            flow: "connect_url",
            account_id: "acc-fp-42",
            connect_url: "https://freepi.ai/connect#t=relogin",
            confirm_code: "RELO-1234",
            expires_at_ms: Date.now() + 300_000,
            interval_ms: 500,
          });
        }
        if (path === "/api/admin/login/fp-relogin-1") {
          return jsonReply(200, {
            id: "fp-relogin-1",
            state: "failed",
            account_id: "acc-fp-42",
            error: {
              code: "identity_mismatch",
              message: "Signed in as @bob, expected @alice.",
            },
          });
        }
        return jsonReply(404);
      }),
    );

    const onClose = vi.fn();
    renderDialog({ reloginAccount: existing, onClose });

    expect(screen.getByRole("heading", { name: "Log in again" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Gemini" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /Sign in to FreePi/i }));

    await waitFor(() =>
      expect(screen.getByRole("alert").textContent).toMatch(/Different account signed in/i),
    );
    expect(screen.getByRole("alert").textContent).toMatch(/Signed in as @bob, expected @alice/i);
    expect(screen.getByRole("alert").textContent).toMatch(/Nothing was changed/i);
    expect(startBody).toMatchObject({ provider: "freepi", account_id: "acc-fp-42" });
    expect(onClose).not.toHaveBeenCalled();
  });

  it("offers API key only for Command Code (no login buttons), shows bad-key errors on blur and submit, and submits valid user_ keys", async () => {
    let submittedBody: Record<string, unknown> | null = null;
    const fetchMock = vi.fn(async (path: string, init?: RequestInit) => {
      if (path === "/api/admin/providers") return jsonReply(200, DEFAULT_PROVIDERS);
      if (path === "/api/admin/peers") return jsonReply(200, []);
      if (path === "/api/admin/accounts" && init?.method === "POST") {
        submittedBody = JSON.parse(String(init.body)) as Record<string, unknown>;
        return jsonReply(201, { id: "acc-cc-1", provider: "commandcode", name: "cc-main" });
      }
      return jsonReply(404);
    });
    vi.stubGlobal("fetch", fetchMock);

    const onClose = vi.fn();
    renderDialog({ browserLogin: true, initialProvider: "commandcode", onClose });
    await waitFor(() => expect(screen.getByLabelText("API key")).toBeTruthy());

    // API key only: no browser launch, OAuth sign-in, or cookie paste controls.
    expect(screen.queryByRole("button", { name: /Launch browser/i })).toBeNull();
    expect(screen.queryByRole("button", { name: /Sign in/i })).toBeNull();
    expect(screen.queryByRole("button", { name: /Isolated Chrome/i })).toBeNull();
    expect(screen.queryByLabelText("Cookies")).toBeNull();

    const keyInput = screen.getByLabelText("API key") as HTMLInputElement;
    // Inline bad-key error appears on blur before submit, keeps input, and clears when fixed.
    fireEvent.change(keyInput, { target: { value: "sk-not-commandcode" } });
    fireEvent.blur(keyInput);
    expect(screen.getByText(/Command Code API keys start with user_/i)).toBeTruthy();
    expect(keyInput.getAttribute("aria-invalid")).toBe("true");
    expect(keyInput.value).toBe("sk-not-commandcode");

    // Bare "user_" prefix is also rejected on submit and never calls login or accounts endpoints.
    fireEvent.change(keyInput, { target: { value: "user_" } });
    fireEvent.change(screen.getByLabelText(/Account name/i), { target: { value: "cc-main" } });
    fireEvent.click(screen.getByRole("button", { name: "Add account" }));
    expect(screen.getByText(/Command Code API keys start with user_/i)).toBeTruthy();
    expect(fetchMock.mock.calls.some(([p]) => p === "/api/admin/login/start")).toBe(false);
    expect(fetchMock.mock.calls.some(([p]) => p === "/api/admin/accounts")).toBe(false);

    // Valid user_ key clears error and submits to POST /api/admin/accounts.
    fireEvent.change(keyInput, { target: { value: "user_valid_abc123" } });
    expect(screen.queryByText(/Command Code API keys start with user_/i)).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Add account" }));

    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(submittedBody).toMatchObject({
      provider: "commandcode",
      name: "cc-main",
      secret: "user_valid_abc123",
    });
  });

  it("shows Update API key (never Log in again) when replacing an expired Command Code key", async () => {
    const expiredCc: Account = {
      id: "acc-cc-exp",
      provider: "commandcode",
      name: "cc-main",
      label: "Main CC",
      group: "go",
      plan: "",
      priority: 1,
      status: "expired",
      status_reason: "auth_failed",
      quota: [],
      details: {},
      proxy_url_set: false,
      secret_hint: "1234",
      created_at_ms: 1700000000000,
    };
    let submittedBody: Record<string, unknown> | null = null;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers") return jsonReply(200, DEFAULT_PROVIDERS);
        if (path === "/api/admin/accounts" && init?.method === "POST") {
          submittedBody = JSON.parse(String(init.body)) as Record<string, unknown>;
          return jsonReply(200, { ...expiredCc, status: "active" });
        }
        return jsonReply(404);
      }),
    );

    const onClose = vi.fn();
    renderDialog({ browserLogin: true, reloginAccount: expiredCc, onClose });

    expect(screen.getByRole("heading", { name: "Update API key" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: /Sign in/i })).toBeNull();
    expect(screen.queryByRole("button", { name: /Launch browser/i })).toBeNull();

    fireEvent.change(screen.getByLabelText("API key"), { target: { value: "user_fresh_key" } });
    fireEvent.click(screen.getByRole("button", { name: "Update key" }));

    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(submittedBody).toMatchObject({
      provider: "commandcode",
      name: "cc-main",
      secret: "user_fresh_key",
    });
  });

  it("uses API key only for an openai-compat instance even when its id collides with a built-in login-flow name", async () => {
    const customProviders: Provider[] = [
      makeProvider("gemini", "gemini", "Gemini"),
      makeProvider("freecode", "openai-compat", "Custom Proxy"),
    ];
    const expiredCustom: Account = {
      id: "acc-cust-1",
      provider: "freecode",
      name: "cust-main",
      label: "Custom",
      group: "",
      plan: "",
      priority: 0,
      status: "expired",
      status_reason: "",
      quota: [],
      details: {},
      proxy_url_set: false,
      secret_hint: "abcd",
      created_at_ms: 1700000000000,
    };
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string) => {
        if (path === "/api/admin/providers") return jsonReply(200, customProviders);
        if (path === "/api/admin/peers") return jsonReply(200, []);
        return jsonReply(404);
      }),
    );

    renderDialog({ browserLogin: true, reloginAccount: expiredCustom });
    await waitFor(() => expect(screen.getByRole("heading", { name: "Update API key" })).toBeTruthy());
    expect(screen.getByLabelText("API key")).toBeTruthy();
    expect(screen.queryByRole("button", { name: /Sign in/i })).toBeNull();
    expect(screen.queryByRole("button", { name: /Launch browser/i })).toBeNull();
  });

  it("signs agy in from a host without its own browser by pasting the redirect address", async () => {
    let pollCount = 0;
    const completed: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers") {
          return jsonReply(200, [
            ...DEFAULT_PROVIDERS,
            makeProvider("antigravity", "antigravity", "Antigravity"),
          ]);
        }
        if (path === "/api/admin/login/start" && init?.method === "POST") {
          return jsonReply(200, {
            id: "ag-1",
            provider: "antigravity",
            flow: "redirect",
            auth_url: "https://accounts.google.com/o/oauth2/v2/auth?state=s1",
            expires_at_ms: Date.now() + 300_000,
            interval_ms: 500,
          });
        }
        if (path === "/api/admin/login/ag-1/complete" && init?.method === "POST") {
          const body = JSON.parse(String(init.body)) as { redirect_url: string };
          completed.push(body.redirect_url);
          return jsonReply(204);
        }
        if (path === "/api/admin/login/ag-1") {
          pollCount += 1;
          const done = completed.length > 0 && pollCount > 1;
          return jsonReply(200, {
            id: "ag-1",
            state: done ? "done" : "pending",
            account_id: done ? "acc-9" : undefined,
          });
        }
        return jsonReply(404);
      }),
    );

    const onClose = vi.fn();
    renderDialog({ browserLogin: false, hostName: "bbserver", onClose });
    fireEvent.click(await screen.findByRole("button", { name: "agy" }));
    const google = screen.getByRole("button", { name: /Login with Google/ });
    expect(google.getAttribute("aria-disabled")).not.toBe("true");
    expect((google as HTMLButtonElement).disabled).toBe(false);
    fireEvent.click(screen.getByRole("button", { name: "Continue with Google" }));

    const link = await screen.findByRole("link", { name: /Open Google sign-in/ });
    expect(link.getAttribute("href")).toBe("https://accounts.google.com/o/oauth2/v2/auth?state=s1");

    const box = screen.getByLabelText("Address after sign-in") as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "not an address" } });
    fireEvent.click(screen.getByRole("button", { name: "Finish sign-in" }));
    await waitFor(() => expect(screen.getByText(/starts with http:\/\/127\.0\.0\.1/)).toBeTruthy());
    expect(completed).toEqual([]);
    expect(box.value).toBe("not an address");

    const address = "http://127.0.0.1:51234/callback?state=s1&code=4%2Fabc&scope=email";
    fireEvent.change(box, { target: { value: `  ${address}  ` } });
    fireEvent.click(screen.getByRole("button", { name: "Finish sign-in" }));
    await waitFor(() => expect(completed).toEqual([address]));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1), { timeout: 3000 });
  });

  it("shows Login with Command Code only when capabilities list commandcode, handles headless paste errors and done state", async () => {
    let completeAttempt = 0;
    let pollCount = 0;
    let completed = false;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers") return jsonReply(200, DEFAULT_PROVIDERS);
        if (path === "/api/admin/login/start" && init?.method === "POST") {
          return jsonReply(200, {
            id: "cc-1",
            provider: "commandcode",
            flow: "redirect",
            auth_url:
              "https://commandcode.ai/studio/auth/cli?callback=http://127.0.0.1:54321/callback&state=st1&mode=redirect",
            expires_at_ms: Date.now() + 300_000,
            interval_ms: 500,
          });
        }
        if (path === "/api/admin/login/cc-1/complete" && init?.method === "POST") {
          completeAttempt += 1;
          if (completeAttempt === 1) {
            return jsonReply(400, { error: { code: "state_mismatch", message: "Invalid state" } });
          }
          if (completeAttempt === 2) {
            return jsonReply(400, { error: { code: "login_denied", message: "Access denied" } });
          }
          if (completeAttempt === 3) {
            return jsonReply(409, { error: { code: "login_finished", message: "Already finished" } });
          }
          if (completeAttempt === 4) {
            return jsonReply(400, { error: { code: "credential_rejected", message: "Bad key" } });
          }
          completed = true;
          return jsonReply(204);
        }
        if (path === "/api/admin/login/cc-1") {
          pollCount += 1;
          return jsonReply(200, {
            id: "cc-1",
            state: completed && pollCount > 1 ? "done" : "pending",
            account_id: completed ? "acc-cc-1" : undefined,
          });
        }
        return jsonReply(404);
      }),
    );

    // Without capability: no Login with Command Code card.
    const first = renderDialog({ browserLogin: false, initialProvider: "commandcode" });
    expect(screen.queryByRole("button", { name: /Login with Command Code/i })).toBeNull();
    first.unmount();

    // With capability on headless host: Login with Command Code appears above API key.
    const onClose = vi.fn();
    renderDialog({
      browserLogin: false,
      loginProviders: ["commandcode"],
      hostName: "bbserver",
      initialProvider: "commandcode",
      onClose,
    });

    const methodButtons = screen.getAllByRole("button", { name: /Login with Command Code|API key/i });
    expect(methodButtons[0]?.textContent).toMatch(/Login with Command Code/);
    expect(methodButtons[0]?.textContent).toMatch(/Recommended/);

    // Start login.
    fireEvent.click(screen.getByRole("button", { name: "Login with Command Code" }));
    const link = await screen.findByRole("link", { name: /Open sign-in link/i });
    expect(link.getAttribute("href")).toContain("commandcode.ai/studio/auth/cli");
    expect(screen.getByText(/remaining/i)).toBeTruthy();

    // Headless paste-back: address without apiKey= or error= is rejected client-side without echoing the pasted value.
    const box = screen.getByLabelText("Address after sign-in") as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "http://127.0.0.1:54321/callback?state=st1&code=nope" } });
    fireEvent.click(screen.getByRole("button", { name: "Finish sign-in" }));
    const clientErr = await screen.findByText(/contains apiKey=/i);
    expect(clientErr.textContent).not.toContain("code=nope");

    // State mismatch error shown inline.
    fireEvent.change(box, { target: { value: "http://127.0.0.1:54321/callback?state=old&apiKey=user_1" } });
    fireEvent.click(screen.getByRole("button", { name: "Finish sign-in" }));
    expect(await screen.findByText(/older sign-in attempt/i)).toBeTruthy();

    // Denied error shown inline.
    fireEvent.change(box, { target: { value: "http://127.0.0.1:54321/callback?error=access_denied" } });
    fireEvent.click(screen.getByRole("button", { name: "Finish sign-in" }));
    expect(await screen.findByText(/Sign-in was denied/i)).toBeTruthy();

    // 409 login_finished and credential_rejected shown inline.
    fireEvent.change(box, { target: { value: "http://127.0.0.1:54321/callback?state=st1&apiKey=user_2" } });
    fireEvent.click(screen.getByRole("button", { name: "Finish sign-in" }));
    expect(await screen.findByText(/already completed/i)).toBeTruthy();

    fireEvent.change(box, { target: { value: "http://127.0.0.1:54321/callback?state=st1&apiKey=user_bad" } });
    fireEvent.click(screen.getByRole("button", { name: "Finish sign-in" }));
    const keyErr = await screen.findByText(/rejected that API key/i);
    expect(keyErr.textContent).not.toContain("user_bad");

    // Valid callback finishes -> shows "Account added" mentioning existing key replacement.
    fireEvent.change(box, { target: { value: "http://127.0.0.1:54321/callback?state=st1&apiKey=user_ok" } });
    fireEvent.click(screen.getByRole("button", { name: "Finish sign-in" }));
    expect(await screen.findByRole("heading", { name: "Account added" })).toBeTruthy();
    expect(screen.getByText(/existing API key was replaced/i)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("offers Paste API key instead and Try again when Command Code login fails or expires", async () => {
    let pollCount = 0;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers") return jsonReply(200, DEFAULT_PROVIDERS);
        if (path === "/api/admin/login/start" && init?.method === "POST") {
          return jsonReply(200, {
            id: "cc-fail",
            provider: "commandcode",
            flow: "redirect",
            auth_url:
              "https://commandcode.ai/studio/auth/cli?callback=http://127.0.0.1:54321/callback&state=st2&mode=redirect",
            expires_at_ms: Date.now() + 300_000,
            interval_ms: 500,
          });
        }
        if (path === "/api/admin/login/cc-fail") {
          pollCount += 1;
          if (pollCount === 1) return jsonReply(200, { id: "cc-fail", state: "pending" });
          return jsonReply(200, { id: "cc-fail", state: "expired" });
        }
        return jsonReply(404);
      }),
    );

    renderDialog({
      browserLogin: true,
      loginProviders: ["commandcode"],
      initialProvider: "commandcode",
    });

    fireEvent.click(screen.getByRole("button", { name: "Login with Command Code" }));
    expect(await screen.findByRole("link", { name: /Open sign-in link/i })).toBeTruthy();

    // Poll returns expired -> alert has Try again and Paste API key instead.
    expect(await screen.findByRole("button", { name: "Try again" }, { timeout: 2500 })).toBeTruthy();
    const fallbackBtn = screen.getByRole("button", { name: "Paste API key instead" });
    fireEvent.click(fallbackBtn);

    expect(screen.getByLabelText("API key")).toBeTruthy();
  });

  it("maps account_name_taken, identity_mismatch, identity_in_use and shows Now signed in as on Command Code re-login", async () => {
    let completeAttempt = 0;
    let pollCount = 0;
    let completed = false;
    const reloginAcc: Account = {
      id: "acc-cc-old",
      provider: "commandcode",
      name: "cc-main",
      label: "",
      group: "go",
      plan: "",
      priority: 1,
      status: "expired",
      status_reason: "",
      quota: [],
      details: {},
      proxy_url_set: false,
      secret_hint: "1234",
      created_at_ms: 1700000000000,
    };
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string, init?: RequestInit) => {
        if (path === "/api/admin/providers") return jsonReply(200, DEFAULT_PROVIDERS);
        if (path === "/api/admin/login/start" && init?.method === "POST") {
          return jsonReply(200, {
            id: "cc-relogin",
            provider: "commandcode",
            flow: "redirect",
            account_id: "acc-cc-old",
            auth_url:
              "https://commandcode.ai/studio/auth/cli?callback=http://127.0.0.1:54321/callback&state=st3&mode=redirect",
            expires_at_ms: Date.now() + 300_000,
            interval_ms: 500,
          });
        }
        if (path === "/api/admin/login/cc-relogin/complete" && init?.method === "POST") {
          completeAttempt += 1;
          if (completeAttempt === 1) {
            return jsonReply(409, { error: { code: "account_name_taken", message: "Name taken" } });
          }
          if (completeAttempt === 2) {
            return jsonReply(409, { error: { code: "identity_mismatch", message: "Wrong user" } });
          }
          if (completeAttempt === 3) {
            return jsonReply(409, { error: { code: "identity_in_use", message: "User in use" } });
          }
          completed = true;
          return jsonReply(204);
        }
        if (path === "/api/admin/login/cc-relogin") {
          pollCount += 1;
          return jsonReply(200, {
            id: "cc-relogin",
            state: completed && pollCount > 1 ? "done" : "pending",
            account_id: "acc-cc-old",
            identity: completed ? "badry@example.com" : undefined,
            identity_bound: completed ? true : undefined,
          });
        }
        return jsonReply(404);
      }),
    );

    renderDialog({
      browserLogin: false,
      loginProviders: ["commandcode"],
      reloginAccount: reloginAcc,
    });

    fireEvent.click(screen.getByRole("button", { name: "Login with Command Code" }));
    const box = (await screen.findByLabelText("Address after sign-in")) as HTMLTextAreaElement;

    fireEvent.change(box, { target: { value: "http://127.0.0.1:54321/callback?state=st3&apiKey=user_1" } });
    fireEvent.click(screen.getByRole("button", { name: "Finish sign-in" }));
    expect(await screen.findByText(/Log in again from that account's menu/i)).toBeTruthy();

    fireEvent.change(box, { target: { value: "http://127.0.0.1:54321/callback?state=st3&apiKey=user_2" } });
    fireEvent.click(screen.getByRole("button", { name: "Finish sign-in" }));
    expect(await screen.findByText(/belongs to another Command Code user/i)).toBeTruthy();

    fireEvent.change(box, { target: { value: "http://127.0.0.1:54321/callback?state=st3&apiKey=user_3" } });
    fireEvent.click(screen.getByRole("button", { name: "Finish sign-in" }));
    expect(await screen.findByText(/Another account already holds this Command Code user/i)).toBeTruthy();

    fireEvent.change(box, { target: { value: "http://127.0.0.1:54321/callback?state=st3&apiKey=user_ok" } });
    fireEvent.click(screen.getByRole("button", { name: "Finish sign-in" }));
    expect(await screen.findByText(/Now signed in as/i)).toBeTruthy();
    expect(screen.getByText("badry@example.com")).toBeTruthy();
  });
});
