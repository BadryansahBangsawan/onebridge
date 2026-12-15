import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { SettingsPage } from "../../routes/_app/settings";
import { ShellContext } from "../shell/ShellContext";
import type { EgressRoute } from "./api";
import { BenchSettingsSection } from "./BenchSettingsSection";
import { EgressRoutesSection } from "./EgressRoutesSection";
import { R2Section, TelegramSection } from "./NotificationsSection";
import { PeersSection } from "./PeersSection";
import { RetentionSection } from "./RetentionSection";
import { SystemSection } from "./SystemSection";

vi.mock("@tanstack/react-router", async () => {
  const actual = await vi.importActual<typeof import("@tanstack/react-router")>("@tanstack/react-router");
  return {
    ...actual,
    Link: ({ children, to, ...rest }: { children: ReactNode; to: string; [k: string]: unknown }) => (
      <a href={to} {...rest}>
        {children}
      </a>
    ),
  };
});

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

function wrap(ui: ReactNode) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <ShellContext.Provider
        value={{
          caps: {
            browser_login: true,
            version: "0.1.21",
            auth: "loopback",
            api_base: "http://127.0.0.1:20198/v1",
          },
          stream: "live",
          openDrawer: () => {},
          openCommand: () => {},
        }}
      >
        {ui}
      </ShellContext.Provider>
    </QueryClientProvider>,
  );
}

describe("Settings sections", () => {
  it("saves retention segmented controls immediately and shows error + Retry on failure", async () => {
    let failNext = true;
    const putBodies: unknown[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      if (url.includes("/api/admin/settings/retention") && init?.method === "PUT") {
        putBodies.push(JSON.parse(String(init.body)));
        if (failNext) {
          return new Response(JSON.stringify({ error: { code: "internal", message: "Write failed" } }), {
            status: 500,
            headers: { "content-type": "application/json" },
          });
        }
        return new Response(JSON.stringify(JSON.parse(String(init.body))), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      return new Response(JSON.stringify({ request_days: 14, events_days: 14, backup_keep: 7 }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });

    wrap(<RetentionSection />);
    const logsGroup = await screen.findByRole("tablist", { name: "Request logs retention" });
    expect(screen.queryByRole("button", { name: "Save" })).toBeNull();

    // First click fails -> shows alert and Retry button
    fireEvent.click(within(logsGroup).getByRole("tab", { name: "30 d" }));
    expect(await screen.findByText(/Write failed/)).toBeTruthy();
    expect(putBodies).toEqual([{ request_days: 30, events_days: 14, backup_keep: 7 }]);

    // Retry succeeds -> shows Saved
    failNext = false;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("Saved")).toBeTruthy();
    expect(putBodies).toHaveLength(2);
  });

  it("shows R2 as Not set up until configured, opens R2 dialog, validates required fields, and shows Edit after saving", async () => {
    let r2State = {
      enabled: false,
      account_id: "",
      bucket: "",
      access_key_id: "",
      secret_set: false,
      prefix: "onebridge/",
      keep_days: 30,
    };
    const putCalls: unknown[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      if (url.includes("/api/admin/settings/r2") && init?.method === "PUT") {
        const body = JSON.parse(String(init.body));
        putCalls.push(body);
        r2State = { ...r2State, ...body, secret_set: Boolean(body.secret_access_key) };
        return new Response(JSON.stringify(r2State), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      if (url.includes("/api/admin/settings/r2")) {
        return new Response(JSON.stringify(r2State), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      if (url.includes("/api/admin/settings/retention")) {
        return new Response(JSON.stringify({ request_days: 14, events_days: 14, backup_keep: 7 }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      return new Response(
        JSON.stringify({
          version: "0.1.21",
          uptime_s: 3600,
          home: "~/.onebridge",
          db_size_bytes: 405 * 1024,
          last_backup_ms: Date.now() - 60_000,
          doctor: [],
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    });

    wrap(<R2Section />);
    expect(await screen.findByText("Not set up")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Set up" }));

    const dialog = screen.getByRole("dialog", { name: "Cloudflare R2" });
    expect(dialog.querySelector("form")).not.toBeNull();
    expect((within(dialog).getByLabelText("Keep (days)") as HTMLInputElement).value).toBe("30");
    expect((within(dialog).getByLabelText("Prefix") as HTMLInputElement).value).toBe("onebridge/");

    // Turning backups on with empty Account id + Bucket must show inline errors on BOTH
    fireEvent.click(within(dialog).getByRole("switch", { name: "Upload backups to R2" }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
    expect(await within(dialog).findByText(/account id is required/i)).toBeTruthy();
    expect(within(dialog).getByText(/bucket is required/i)).toBeTruthy();
    expect(putCalls).toHaveLength(0);

    fireEvent.change(within(dialog).getByLabelText("Account id"), { target: { value: "acc-1" } });
    fireEvent.change(within(dialog).getByLabelText("Bucket"), { target: { value: "ob-backups" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));

    await waitFor(() => expect(putCalls).toHaveLength(1));
    expect(await screen.findByRole("button", { name: "Edit" })).toBeTruthy();
  });

  it("shows the alert switches off and explains why until Telegram is set up", async () => {
    const puts: unknown[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (_input, init) => {
      if (init?.method === "PUT") puts.push(JSON.parse(String(init.body)));
      return new Response(
        JSON.stringify({
          enabled: false,
          chat_id: "",
          bot_token_set: false,
          quota_low_percent: 10,
          events: {
            quota_low: true,
            provider_down: true,
            pool_eta: true,
            new_models: true,
            backup_failed: true,
          },
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    });

    wrap(<TelegramSection />);
    const quotaSwitch = (await screen.findByRole("switch", {
      name: "An account runs low on quota",
    })) as HTMLButtonElement;
    expect(quotaSwitch.disabled).toBe(true);
    expect(quotaSwitch.getAttribute("aria-checked")).toBe("false");
    expect(screen.getByText(/Set up Telegram first to choose which alerts you get\./)).toBeTruthy();

    fireEvent.click(quotaSwitch);
    expect(puts).toHaveLength(0);
  });

  it("refuses to save a Telegram setup with no chat id and no token", async () => {
    const puts: unknown[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (_input, init) => {
      if (init?.method === "PUT") puts.push(JSON.parse(String(init.body)));
      return new Response(
        JSON.stringify({
          enabled: false,
          chat_id: "",
          bot_token_set: false,
          quota_low_percent: 10,
          events: {},
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    });

    wrap(<TelegramSection />);
    fireEvent.click(await screen.findByRole("button", { name: "Set up Telegram" }));
    const dialog = screen.getByRole("dialog", { name: "Set up Telegram" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));

    expect(await within(dialog).findByText("Paste the chat id the bot should post to.")).toBeTruthy();
    expect(within(dialog).getByText("Paste the bot token from @BotFather.")).toBeTruthy();
    expect(dialog.hasAttribute("open")).toBe(true);
    expect(puts).toHaveLength(0);
  });

  it("asks before a dirty Telegram edit is discarded and closes a clean form at once", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(
      async () =>
        new Response(
          JSON.stringify({
            enabled: true,
            chat_id: "@audit_channel",
            bot_token_set: true,
            bot_token_hint: "9876",
            quota_low_percent: 10,
            events: { quota_low: true },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        ),
    );

    wrap(<TelegramSection />);
    const edit = await screen.findByRole("button", { name: "Edit" });

    // A form nobody touched closes without a question.
    fireEvent.click(edit);
    let dialog = screen.getByRole("dialog", { name: "Telegram settings" }) as HTMLDialogElement;
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(document.querySelectorAll("dialog[open]")).toHaveLength(0));

    // A typed chat id asks first; Escape then Cancel keeps the form and its value.
    fireEvent.click(edit);
    dialog = screen.getByRole("dialog", { name: "Telegram settings" }) as HTMLDialogElement;
    const chat = within(dialog).getByLabelText("Chat id") as HTMLInputElement;
    fireEvent.change(chat, { target: { value: "@changed_draft" } });
    fireEvent(dialog, new Event("cancel", { bubbles: true, cancelable: true }));
    expect(await screen.findByRole("heading", { name: "Discard changes?" })).toBeTruthy();
    const cancels = screen.getAllByRole("button", { name: "Cancel" });
    fireEvent.click(cancels[cancels.length - 1] as HTMLButtonElement);
    await waitFor(() => expect(screen.queryByRole("heading", { name: "Discard changes?" })).toBeNull());
    expect(chat.closest("dialog")?.hasAttribute("open")).toBe(true);
    expect(chat.value).toBe("@changed_draft");

    // Escape again, then Discard closes it; reopening shows the stored chat id.
    fireEvent(dialog, new Event("cancel", { bubbles: true, cancelable: true }));
    fireEvent.click(await screen.findByRole("button", { name: "Discard" }));
    await waitFor(() => expect(document.querySelectorAll("dialog[open]")).toHaveLength(0));
    fireEvent.click(edit);
    const reopened = screen.getByRole("dialog", { name: "Telegram settings" });
    expect(reopened.hasAttribute("open")).toBe(true);
    expect((within(reopened).getByLabelText("Chat id") as HTMLInputElement).value).toBe("@audit_channel");
  });

  it("asks before a typed Add peer form is thrown away", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(
      async () =>
        new Response(JSON.stringify([]), {
          status: 200,
          headers: { "content-type": "application/json" },
        }),
    );

    wrap(<PeersSection />);
    fireEvent.click(await screen.findByRole("button", { name: "Add peer" }));
    const dialog = screen.getByRole("dialog", { name: "Add peer" });
    fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "Office Mac" } });
    fireEvent(dialog, new Event("cancel", { bubbles: true, cancelable: true }));
    expect(await screen.findByRole("heading", { name: "Discard changes?" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Discard" }));
    await waitFor(() => expect(document.querySelectorAll("dialog[open]")).toHaveLength(0));
  });

  it("asks before a typed Add route form is thrown away", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(
      async () =>
        new Response(JSON.stringify([]), {
          status: 200,
          headers: { "content-type": "application/json" },
        }),
    );

    wrap(<EgressRoutesSection />);
    const addButtons = await screen.findAllByRole("button", { name: /Add route/ });
    fireEvent.click(addButtons[0] as HTMLButtonElement);
    const dialog = screen.getByRole("dialog", { name: "Add route" });
    fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "SG proxy" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(await screen.findByRole("heading", { name: "Discard changes?" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Discard" }));
    await waitFor(() => expect(document.querySelectorAll("dialog[open]")).toHaveLength(0));
  });

  it("shows dimmed Telegram event rows until configured, then saves per-event toggles immediately", async () => {
    let tgState = {
      enabled: false,
      chat_id: "",
      bot_token_set: false,
      bot_token_hint: undefined as string | undefined,
      quota_low_percent: 10,
      events: {
        quota_low: true,
        provider_down: true,
        pool_eta: true,
        new_models: false,
        backup_failed: true,
      },
    };
    const putBodies: unknown[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      if (url.includes("/api/admin/settings/telegram") && init?.method === "PUT") {
        const body = JSON.parse(String(init.body));
        putBodies.push(body);
        tgState = {
          ...tgState,
          enabled: Boolean(body.enabled),
          chat_id: body.chat_id ?? tgState.chat_id,
          quota_low_percent: body.quota_low_percent ?? tgState.quota_low_percent,
          bot_token_set: tgState.bot_token_set || Boolean(body.bot_token),
          bot_token_hint: body.bot_token ? String(body.bot_token).slice(-4) : tgState.bot_token_hint,
          events: { ...tgState.events, ...(body.events ?? {}) },
        };
        return new Response(JSON.stringify(tgState), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      return new Response(JSON.stringify(tgState), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });

    wrap(<TelegramSection />);
    const setupBtn = await screen.findByRole("button", { name: "Set up Telegram" });
    const quotaSwitch = screen.getByRole("switch", {
      name: "An account runs low on quota",
    }) as HTMLButtonElement;
    expect(quotaSwitch.disabled).toBe(true);

    // Configure via dialog
    fireEvent.click(setupBtn);
    const dialog = screen.getByRole("dialog", { name: "Set up Telegram" });
    const chatInput = within(dialog).getByLabelText("Chat id") as HTMLInputElement;
    const quotaInput = within(dialog).getByLabelText("Quota low threshold (%)") as HTMLInputElement;
    expect(chatInput.getAttribute("inputmode")).not.toBe("numeric");

    // Out-of-range quota_low_percent blocks save and preserves input
    fireEvent.change(quotaInput, { target: { value: "60" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
    expect(await within(dialog).findByText("Between 1 and 50.")).toBeTruthy();
    expect(quotaInput.value).toBe("60");
    expect(putBodies).toHaveLength(0);

    fireEvent.change(quotaInput, { target: { value: "15" } });
    fireEvent.change(chatInput, { target: { value: "@onebridge_alerts" } });
    fireEvent.change(within(dialog).getByLabelText("Bot token"), { target: { value: "123456:token9876" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));

    await waitFor(() => expect(putBodies).toHaveLength(1));
    expect(putBodies[0]).toMatchObject({
      chat_id: "@onebridge_alerts",
      quota_low_percent: 15,
      bot_token: "123456:token9876",
    });

    // Once configured, rows are enabled and toggling saves immediately
    const newModelsSwitch = await screen.findByRole("switch", { name: "New models appear" });
    await waitFor(() => expect((newModelsSwitch as HTMLButtonElement).disabled).toBe(false));
    fireEvent.click(newModelsSwitch);
    await waitFor(() => expect(putBodies).toHaveLength(2));
    expect(putBodies[1]).toMatchObject({
      events: {
        quota_low: true,
        provider_down: true,
        pool_eta: true,
        new_models: true,
        backup_failed: true,
      },
    });
  });

  it("renders egress routes, assignments with env read-only, route select calling PUT assignments, and tunnel manage dialog", async () => {
    const putAssignments: unknown[] = [];
    const putTunnels: unknown[] = [];
    let routes: EgressRoute[] = [
      {
        id: "direct",
        name: "Direct",
        kind: "direct",
        status: "ok",
        exit_ip_hint: "13.212.•.•",
        handshake_ms: 48,
        checked_at: Date.now(),
        error: null,
        proxy_url_hint: null,
        used_by: [{ provider: "freepi", accounts: 0 }],
      },
      {
        id: "mac-tunnel",
        name: "Home IP · via Mac",
        kind: "tunnel",
        status: "ok",
        exit_ip_hint: "179.65.•.•",
        handshake_ms: 640,
        checked_at: Date.now(),
        error: null,
        proxy_url_hint: null,
        used_by: [{ provider: "antigravity", accounts: 0 }],
      },
      {
        id: "proxy-sg",
        name: "Residential SG",
        kind: "proxy",
        status: "down",
        exit_ip_hint: null,
        handshake_ms: null,
        checked_at: Date.now(),
        error: "timeout",
        proxy_url_hint: "1080",
        used_by: [],
      },
    ];
    let assignments = [
      { provider: "antigravity", route: "mac-tunnel", source: "env", overrides: [] },
      { provider: "freepi", route: "direct", source: "setting", overrides: [] },
    ];
    let tunnels = [
      {
        id: "share-mac",
        mode: "share",
        enabled: true,
        ssh_host: "bbserver",
        remote_port: 20181,
        local_port: null,
        state: "connected",
        since: Date.now() - 3600_000,
        last_drop: null,
        rtt_ms: 210,
        error: null,
        route_id: "mac-tunnel",
      },
    ];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      const json = (data: unknown, status = 200) =>
        new Response(JSON.stringify(data), { status, headers: { "content-type": "application/json" } });

      if (url.includes("/api/admin/egress/routes/proxy-sg/test") && method === "POST") {
        routes = routes.map((r) => (r.id === "proxy-sg" ? { ...r, status: "ok", handshake_ms: 112 } : r));
        return json(routes[2]);
      }
      if (url.includes("/api/admin/egress/routes") && method === "GET") return json(routes);
      if (url.includes("/api/admin/egress/assignments/freepi") && method === "PUT") {
        const body = JSON.parse(String(init?.body));
        putAssignments.push({ provider: "freepi", body });
        assignments = assignments.map((a) => (a.provider === "freepi" ? { ...a, route: body.route } : a));
        return json(assignments[1]);
      }
      if (url.includes("/api/admin/egress/assignments") && method === "GET") return json(assignments);
      if (url.includes("/api/admin/egress/tunnels/share-mac") && method === "PUT") {
        const body = JSON.parse(String(init?.body));
        putTunnels.push(body);
        tunnels = tunnels.map((t) => (t.id === "share-mac" ? { ...t, ...body } : t));
        return json(tunnels[0]);
      }
      if (url.includes("/api/admin/egress/tunnels") && method === "GET") return json(tunnels);
      if (url.includes("/api/admin/providers")) {
        return json([
          { id: "antigravity", kind: "antigravity", display: "Antigravity" },
          { id: "freepi", kind: "freepi", display: "FreePi" },
        ]);
      }
      return json([]);
    });

    wrap(<EgressRoutesSection />);

    const routesSection = await screen.findByRole("region", { name: "Routes" });
    expect(await within(routesSection).findByText("Direct")).toBeTruthy();
    expect(within(routesSection).getByText("13.212.•.•")).toBeTruthy();
    expect(within(routesSection).getByText("48 ms")).toBeTruthy();
    expect(within(routesSection).getByText("Residential SG")).toBeTruthy();

    // Env-set assignment is read-only with env name
    expect(screen.getByText("Set by ONEBRIDGE_EGRESS_ANTIGRAVITY")).toBeTruthy();
    const agySelect = screen.getByLabelText("Route for Antigravity") as HTMLSelectElement;
    expect(agySelect.disabled).toBe(true);

    // Changing FreePi route calls PUT /api/admin/egress/assignments/freepi
    const freepiSelect = screen.getByLabelText("Route for FreePi") as HTMLSelectElement;
    fireEvent.change(freepiSelect, { target: { value: "mac-tunnel" } });
    await waitFor(() =>
      expect(putAssignments).toEqual([{ provider: "freepi", body: { route: "mac-tunnel" } }]),
    );

    // Manage device tunnel dialog shows live steps and saves
    fireEvent.click(screen.getByRole("button", { name: "Manage" }));
    const dialog = screen.getByRole("dialog", { name: /Share this host's IP/i });
    expect(within(dialog).getByText(/SSH connected · 210 ms/)).toBeTruthy();
    expect(within(dialog).getByText(/Port 20181 open on bbserver/)).toBeTruthy();
    fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(putTunnels).toHaveLength(1));
  });

  it("shows inline Name validation error in AddPeerDialog and refreshes peer status after Test peer", async () => {
    let tested = false;
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      if (url.includes("/api/admin/peers/p1/test") && init?.method === "POST") {
        tested = true;
        return new Response(JSON.stringify({ ok: true, latency_ms: 18 }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      return new Response(
        JSON.stringify([
          {
            id: "p1",
            name: "bbserver",
            url: "https://onebridge.badry.engineer",
            admin_key_hint: "abcd",
            cf_client_id_set: false,
            status: tested ? "ok" : "unknown",
            last_seen_ms: tested ? 1_700_000_000_000 : null,
          },
        ]),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    });

    wrap(<PeersSection />);
    expect(await screen.findByText("Not checked")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Test peer" }));
    expect(await screen.findByText("Reachable")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Add peer" }));
    const dialog = screen.getByRole("dialog");
    expect(dialog.querySelector("form")).not.toBeNull();
    fireEvent.click(screen.getAllByRole("button", { name: "Add peer" }).at(-1) as HTMLElement);
    expect(await screen.findByText("Give the peer a name.")).toBeTruthy();
  });

  it("writes a failed peer test as one plain sentence and keeps the raw error in the title", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const json = (data: unknown) =>
        new Response(JSON.stringify(data), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      if (String(input).includes("/test")) {
        return json({ ok: false, error: "error sending request for url (http://127.0.0.1:9/health)" });
      }
      return json([
        {
          id: "p1",
          name: "Audit peer",
          url: "http://127.0.0.1:9",
          admin_key_hint: "key",
          cf_client_id_set: false,
          status: "down",
          last_seen_ms: null,
        },
      ]);
    });

    wrap(<PeersSection />);
    fireEvent.click(await screen.findByRole("button", { name: "Test peer" }));

    const notice = await screen.findByRole("status");
    expect(notice.textContent).toBe("Could not connect.");
    expect(notice.getAttribute("title")).toBe("error sending request for url (http://127.0.0.1:9/health)");
  });

  it("writes a failed route test as one plain sentence and keeps the raw error in the title", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const json = (data: unknown) =>
        new Response(JSON.stringify(data), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      if (String(input).includes("/api/admin/egress/routes")) {
        return json([
          {
            id: "proxy-sg",
            name: "Residential SG",
            kind: "proxy",
            status: "down",
            exit_ip_hint: null,
            handshake_ms: null,
            checked_at: Date.now(),
            error: "error sending request for url (http://tls.example/health)",
            proxy_url_hint: "1080",
            used_by: [],
          },
        ]);
      }
      return json([]);
    });

    wrap(<EgressRoutesSection />);
    const subtitle = await screen.findByTitle(/Proxy URL/);
    expect(subtitle.textContent).toContain("Could not connect.");
    expect(subtitle.textContent).not.toContain("error sending request");
    expect(subtitle.getAttribute("title")).toContain(
      "error sending request for url (http://tls.example/health)",
    );
  });

  it("renders benchmark toggle, steppers, last run link, and saves changes", async () => {
    const putBodies: unknown[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      const json = (data: unknown) =>
        new Response(JSON.stringify(data), { status: 200, headers: { "content-type": "application/json" } });
      if (url.includes("/api/admin/settings/bench") && init?.method === "PUT") {
        const body = JSON.parse(String(init.body));
        putBodies.push(body);
        return json(body);
      }
      if (url.includes("/api/admin/settings/bench")) {
        return json({ enabled: true, nightly_budget: { gemini: 20 }, hour: "02:00" });
      }
      if (url.includes("/api/admin/providers")) {
        return json([{ id: "gemini", kind: "gemini", display: "Gemini" }]);
      }
      if (url.includes("/api/admin/bench")) {
        return json([
          {
            id: "b1",
            model: "gemini/gemini-2.5-flash",
            provider: "gemini",
            started_ms: Date.now() - 3600_000,
            score_total: 88,
            scores: { tools: 90, json: 90, code: 85, math: 85, format: 90 },
            ttft_ms: 400,
            tokens_per_s: 60,
            tokens_used: 300,
          },
        ]);
      }
      return json([]);
    });

    wrap(<BenchSettingsSection />);
    const toggle = await screen.findByRole("switch", { name: "Run every night" });
    expect(toggle.getAttribute("aria-checked")).toBe("true");
    expect(screen.getByRole("link", { name: /See results/i }).getAttribute("href")).toBe("/models");

    fireEvent.click(screen.getByRole("button", { name: "Increase Gemini budget" }));
    await waitFor(() => expect(putBodies[0]).toMatchObject({ nightly_budget: { gemini: 21 } }));

    fireEvent.click(toggle);
    await waitFor(() => expect(putBodies[1]).toMatchObject({ enabled: false }));
  });

  it("renders System health banner, This host rows, and updates banner when Run doctor runs", async () => {
    const doctorCalls: string[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      if (url.includes("/api/admin/doctor") && method === "POST") {
        doctorCalls.push(url);
        return new Response(
          JSON.stringify({
            checks: [
              { name: "Database", ok: true, detail: "SQLite WAL · 41 MB" },
              { name: "Peer Mac", ok: false, detail: "Timeout" },
            ],
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      return new Response(
        JSON.stringify({
          version: "0.1.21",
          uptime_s: 1200,
          home: "/Users/me/.onebridge",
          db_size_bytes: 2048,
          last_backup_ms: null,
          doctor: [{ check: "Database", ok: true, detail: "OK" }],
          server: {
            bind: "127.0.0.1",
            port: 20140,
            admin_key_set: false,
            admin_key_origin: "unset",
            master_key_source: "keychain",
            master_key_file: null,
          },
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    });

    wrap(<SystemSection />);
    expect(await screen.findByText("Everything is healthy")).toBeTruthy();
    expect(screen.getByText("127.0.0.1:20140")).toBeTruthy();
    expect(screen.getByText("macOS Keychain")).toBeTruthy();
    expect(screen.getByText("Not set")).toBeTruthy();
    expect(screen.queryByRole("textbox")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Run doctor" }));
    await waitFor(() => expect(doctorCalls).toHaveLength(1));
    expect(await screen.findByText(/1 issue found/i)).toBeTruthy();
    expect(screen.getByText(/Peer Mac/)).toBeTruthy();
  });

  it("names a doctor issue in words and keeps the check id in the title", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      if (String(input).includes("/api/admin/doctor") && init?.method === "POST") {
        return new Response(
          JSON.stringify({
            checks: [
              { name: "backup", ok: false, detail: "no backup snapshot found" },
              { name: "spare_peer", ok: false, detail: "unreachable" },
            ],
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      return new Response(
        JSON.stringify({
          version: "0.1.21",
          uptime_s: 1200,
          home: "/Users/me/.onebridge",
          db_size_bytes: 2048,
          last_backup_ms: null,
          doctor: [],
          server: {
            bind: "127.0.0.1",
            port: 20140,
            admin_key_set: false,
            admin_key_origin: "unset",
            master_key_source: "keychain",
            master_key_file: null,
          },
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    });

    wrap(<SystemSection />);
    fireEvent.click(await screen.findByRole("button", { name: "Run doctor" }));

    const backup = await screen.findByText(/Backup snapshot/);
    expect(backup.textContent).toBe("Backup snapshot: no backup snapshot found");
    expect(backup.getAttribute("title")).toBe("backup");
    const unknown = screen.getByText(/Spare peer/);
    expect(unknown.textContent).toBe("Spare peer: unreachable");
    expect(unknown.getAttribute("title")).toBe("spare_peer");
  });

  it("switches across the 5 new Settings tabs, renders each section once, and omits Access & Keys and agy reserve", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      const json = (data: unknown) =>
        new Response(JSON.stringify(data), { status: 200, headers: { "content-type": "application/json" } });
      if (url.includes("/api/admin/egress/routes")) return json([]);
      if (url.includes("/api/admin/egress/assignments")) return json([]);
      if (url.includes("/api/admin/egress/tunnels")) return json([]);
      if (url.includes("/api/admin/settings/retention"))
        return json({ request_days: 14, events_days: 14, backup_keep: 7 });
      if (url.includes("/api/admin/settings/telegram"))
        return json({ enabled: false, chat_id: "", bot_token_set: false });
      if (url.includes("/api/admin/settings/r2"))
        return json({
          enabled: false,
          account_id: "",
          bucket: "",
          access_key_id: "",
          secret_set: false,
          prefix: "onebridge/",
          keep_days: 30,
        });
      if (url.includes("/api/admin/settings/bench"))
        return json({ enabled: true, nightly_budget: {}, hour: "02:00" });
      if (url.includes("/api/admin/system"))
        return json({
          version: "0.1.21",
          uptime_s: 3600,
          home: "~/.onebridge",
          db_size_bytes: 1024,
          last_backup_ms: null,
          doctor: [],
        });
      if (url.includes("/api/admin/import/sources")) return json({ sources: [] });
      return json([]);
    });

    wrap(<SettingsPage />);

    // 5 new tabs; no Access & Keys tab and no API docs & curl button
    expect(await screen.findByRole("tab", { name: "Network", selected: true })).toBeTruthy();
    expect(screen.queryByRole("tab", { name: "Access & Keys" })).toBeNull();
    expect(screen.queryByRole("button", { name: "API docs & curl" })).toBeNull();
    expect(screen.queryByText(/agy reserve/i)).toBeNull();
    expect(screen.getAllByRole("heading", { name: "Routes" })).toHaveLength(1);
    expect(screen.getAllByRole("heading", { name: "Which route each provider uses" })).toHaveLength(1);
    expect(screen.getAllByRole("heading", { name: "Peers" })).toHaveLength(1);
    expect(screen.getAllByRole("heading", { name: "Device tunnel" })).toHaveLength(1);

    fireEvent.click(screen.getByRole("tab", { name: "Backups & data" }));
    expect(await screen.findAllByRole("heading", { name: "Keep history for" })).toHaveLength(1);
    expect(screen.getAllByRole("heading", { name: "Backups" })).toHaveLength(1);

    fireEvent.click(screen.getByRole("tab", { name: "Notifications" }));
    expect(await screen.findAllByRole("heading", { name: "Telegram" })).toHaveLength(1);

    fireEvent.click(screen.getByRole("tab", { name: "Benchmark" }));
    expect(await screen.findAllByRole("heading", { name: "Nightly benchmark" })).toHaveLength(1);
    expect(screen.getAllByRole("heading", { name: "Requests per provider" })).toHaveLength(1);

    fireEvent.click(screen.getByRole("tab", { name: "System" }));
    expect(await screen.findAllByRole("heading", { name: "This host" })).toHaveLength(1);
    expect(screen.getAllByRole("heading", { name: "Import from old bridges" })).toHaveLength(1);
  });

  it("writes the open Settings tab into the URL and follows the hash on load and Back", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(
      async () =>
        new Response(JSON.stringify([]), {
          status: 200,
          headers: { "content-type": "application/json" },
        }),
    );
    window.history.replaceState(null, "", window.location.pathname);

    wrap(<SettingsPage />);
    fireEvent.click(await screen.findByRole("tab", { name: "System" }));

    await waitFor(() => expect(window.location.hash).toBe("#system"));
    expect(screen.getByRole("tab", { name: "System", selected: true })).toBeTruthy();

    fireEvent.click(screen.getByRole("tab", { name: "Backups & data" }));
    await waitFor(() => expect(window.location.hash).toBe("#backups"));

    // Back lands on the previous hash, and the page follows it.
    window.history.replaceState(null, "", "#system");
    window.dispatchEvent(new HashChangeEvent("hashchange"));
    await waitFor(() => expect(screen.getByRole("tab", { name: "System", selected: true })).toBeTruthy());
  });

  it("offers Add tunnel when empty, shows share takeover warning, handles 400 keeping input, and PUTs share-20183", async () => {
    let tunnels: Array<Record<string, unknown>> = [];
    const putCalls: Array<{ url: string; body: Record<string, unknown> }> = [];
    let failFirst = true;

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      const json = (data: unknown, status = 200) =>
        new Response(JSON.stringify(data), { status, headers: { "content-type": "application/json" } });

      if (url.endsWith("/api/admin/egress/tunnels/share-20183") && method === "PUT") {
        const body = JSON.parse(String(init?.body)) as Record<string, unknown>;
        putCalls.push({ url, body });
        if (failFirst) {
          failFirst = false;
          return json({ error: { code: "bad_request", message: "SSH host not allowed" } }, 400);
        }
        const created = {
          id: "share-20183",
          mode: "share",
          enabled: body.enabled,
          ssh_host: body.ssh_host,
          remote_port: body.remote_port,
          local_port: null,
          state: "off",
          since: null,
          last_drop: null,
          rtt_ms: null,
          error: null,
          route_id: null,
        };
        tunnels = [created];
        return json(created);
      }
      if (url.includes("/api/admin/egress/tunnels") && method === "GET") return json(tunnels);
      if (url.includes("/api/admin/egress/routes") && method === "GET") return json([]);
      if (url.includes("/api/admin/egress/assignments") && method === "GET") return json([]);
      if (url.includes("/api/admin/providers")) return json([]);
      return json([]);
    });

    wrap(<EgressRoutesSection />);

    const tunnelSection = await screen.findByRole("region", { name: "Device tunnel" });
    expect(await within(tunnelSection).findByText("No device tunnels configured on this host.")).toBeTruthy();

    fireEvent.click(within(tunnelSection).getByRole("button", { name: /Add tunnel/i }));
    const dialog = screen.getByRole("dialog", { name: "Add tunnel" });

    // Share mode is default and displays the port-takeover warning.
    expect(within(dialog).getByText(/takes it over/i)).toBeTruthy();

    fireEvent.change(within(dialog).getByLabelText("SSH host"), { target: { value: "bbserver" } });
    fireEvent.change(within(dialog).getByLabelText("Remote port"), { target: { value: "20183" } });

    // First submit returns 400 -> error shown inline, inputs kept.
    fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
    expect(await within(dialog).findByRole("alert")).toBeTruthy();
    expect(within(dialog).getByRole("alert").textContent).toMatch(/SSH host not allowed/);
    expect((within(dialog).getByLabelText("SSH host") as HTMLInputElement).value).toBe("bbserver");
    expect((within(dialog).getByLabelText("Remote port") as HTMLInputElement).value).toBe("20183");

    // Second submit succeeds -> sends exact body and refetches the tunnel list.
    fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(within(tunnelSection).getByText(/bbserver · port 20183/)).toBeTruthy());

    expect(putCalls).toHaveLength(2);
    expect(putCalls[1]?.body).toEqual({
      enabled: false,
      ssh_host: "bbserver",
      remote_port: 20183,
    });
    // Header Add tunnel button is available once tunnels exist.
    expect(within(tunnelSection).getByRole("button", { name: /Add tunnel/i })).toBeTruthy();
  });
});
