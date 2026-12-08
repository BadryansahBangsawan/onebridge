import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { SettingsPage } from "../../routes/_app/settings";
import { ShellContext } from "../shell/ShellContext";
import { EgressSection } from "./EgressSection";
import { R2Section, TelegramSection } from "./NotificationsSection";
import { PeersSection } from "./PeersSection";
import { SystemSection } from "./SystemSection";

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

function wrap(ui: React.ReactNode) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <ShellContext.Provider
        value={{
          caps: {
            browser_login: true,
            version: "0.1.5",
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
  it("normalizes partial R2 settings, shows inline Account id error when enabled, and wraps inputs in a form", async () => {
    const putCalls: unknown[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      if (url.includes("/api/admin/settings/r2") && init?.method === "PUT") {
        putCalls.push(JSON.parse(String(init.body)));
        return new Response(null, { status: 204 });
      }
      return new Response(JSON.stringify({ secret_set: false }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });

    const { container } = wrap(<R2Section />);
    const keepInput = (await screen.findByLabelText("Keep (days)")) as HTMLInputElement;
    const prefixInput = screen.getByLabelText("Prefix") as HTMLInputElement;
    expect(keepInput.value).toBe("30");
    expect(prefixInput.value).toBe("onebridge/");
    expect(container.querySelector("form")).not.toBeNull();

    // Turning backups on with empty Account id + Bucket must show inline errors on BOTH
    fireEvent.click(screen.getByRole("switch", { name: "Upload backups to R2" }));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText(/account id is required/i)).toBeTruthy();
    expect(screen.getByText(/bucket is required/i)).toBeTruthy();
    expect(putCalls).toHaveLength(0);

    // Turning backups off and saving succeeds without throwing on undefined strings
    fireEvent.click(screen.getByRole("switch", { name: "Upload backups to R2" }));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(putCalls).toHaveLength(1));
  });

  it("validates Telegram quota_low_percent (1–50), updates bot token hint after saving, and allows @channel input on mobile", async () => {
    let saved = false;
    const putBodies: unknown[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      if (url.includes("/api/admin/settings/telegram") && init?.method === "PUT") {
        saved = true;
        putBodies.push(JSON.parse(String(init.body)));
        return new Response(null, { status: 204 });
      }
      return new Response(
        JSON.stringify({
          enabled: saved,
          chat_id: saved ? "@onebridge_alerts" : "",
          bot_token_set: saved,
          bot_token_hint: saved ? "9876" : null,
          quota_low_percent: saved ? 15 : 10,
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    });

    const { container } = wrap(<TelegramSection />);
    const chatInput = (await screen.findByLabelText("Chat id")) as HTMLInputElement;
    const quotaInput = screen.getByLabelText("Quota low threshold (%)") as HTMLInputElement;
    expect(chatInput.getAttribute("inputmode")).not.toBe("numeric");
    expect(quotaInput.value).toBe("10");
    expect(container.querySelector("form")).not.toBeNull();

    // Out-of-range quota_low_percent blocks save and preserves input
    fireEvent.change(quotaInput, { target: { value: "60" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("Between 1 and 50.")).toBeTruthy();
    expect(quotaInput.value).toBe("60");
    expect(putBodies).toHaveLength(0);

    fireEvent.change(quotaInput, { target: { value: "15" } });
    fireEvent.change(chatInput, { target: { value: "@onebridge_alerts" } });
    fireEvent.change(screen.getByLabelText("Bot token"), { target: { value: "123456:token9876" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect(await screen.findByText(/Stored \(•••9876\)/)).toBeTruthy();
    expect(putBodies).toHaveLength(1);
    expect(putBodies[0]).toMatchObject({
      chat_id: "@onebridge_alerts",
      quota_low_percent: 15,
    });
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

    // Test peer invalidates peer query so pill updates to Reachable
    fireEvent.click(screen.getByRole("button", { name: "Test peer" }));
    expect(await screen.findByText("Reachable")).toBeTruthy();

    // Add peer blank Name shows inline error
    fireEvent.click(screen.getByRole("button", { name: "Add peer" }));
    const dialog = screen.getByRole("dialog");
    expect(dialog.querySelector("form")).not.toBeNull();
    fireEvent.click(screen.getAllByRole("button", { name: "Add peer" }).at(-1) as HTMLElement);
    expect(await screen.findByText("Give the peer a name.")).toBeTruthy();
  });

  it("runs POST /api/admin/doctor from SystemSection and updates check results", async () => {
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
          version: "0.1.5",
          uptime_s: 1200,
          home: "/Users/me/.onebridge",
          db_size_bytes: 2048,
          last_backup_ms: null,
          doctor: [{ check: "Database", ok: true, detail: "OK" }],
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    });

    wrap(<SystemSection />);
    expect(await screen.findByText("All checks pass")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Run doctor" }));
    await waitFor(() => expect(doctorCalls).toHaveLength(1));
    expect(await screen.findByText("Peer Mac")).toBeTruthy();
    expect(screen.getByText("Warnings")).toBeTruthy();
  });

  it("shows an egress the environment sets as read-only", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      const json = (data: unknown) =>
        new Response(JSON.stringify(data), { status: 200, headers: { "content-type": "application/json" } });
      if (url.includes("/api/admin/settings/egress"))
        return json({
          antigravity: { proxy_url_set: true, proxy_url_hint: null, source: "env" },
          freepi: { proxy_url_set: true, proxy_url_hint: "1080", source: "settings" },
        });
      if (url.includes("/api/admin/providers"))
        return json([
          { id: "antigravity", kind: "antigravity" },
          { id: "freepi", kind: "freepi" },
        ]);
      return json([]);
    });

    wrap(<EgressSection />);
    expect(await screen.findByText("Set by ONEBRIDGE_EGRESS_ANTIGRAVITY")).toBeTruthy();
    const envInput = screen.getByRole("textbox", { name: /Proxy URL for Antigravity/ }) as HTMLInputElement;
    expect(envInput.disabled).toBe(true);
    expect(screen.queryByRole("button", { name: "Clear" })).toBeTruthy();
    expect(screen.getAllByRole("button", { name: "Clear" })).toHaveLength(1);
    expect(screen.getByText("Proxy •••1080")).toBeTruthy();
    expect(screen.getByText(/apply after OneBridge restarts/)).toBeTruthy();
  });

  it("switches across all 5 Settings tabs and opens API docs & curl dialog", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      const json = (data: unknown) =>
        new Response(JSON.stringify(data), { status: 200, headers: { "content-type": "application/json" } });
      if (url.includes("/api/admin/settings/retention"))
        return json({ request_days: 14, events_days: 30, backup_keep: 7 });
      if (url.includes("/api/admin/settings/egress")) return json({});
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
      if (url.includes("/api/admin/settings/agy")) return json({ reserve_percent: 5 });
      if (url.includes("/api/admin/settings/bench")) return json({ nightly_budget: {}, hour: "02:00" });
      if (url.includes("/api/admin/system"))
        return json({
          version: "0.1.5",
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

    // Default tab is Access & Keys
    expect(await screen.findByRole("tab", { name: "Access & Keys", selected: true })).toBeTruthy();

    // Open API docs & curl dialog
    fireEvent.click(screen.getAllByRole("button", { name: "API docs & curl" })[0] as HTMLElement);
    expect(await screen.findByRole("heading", { name: "API reference" })).toBeTruthy();
    fireEvent.click(screen.getAllByRole("button", { name: "Close" })[0] as HTMLElement);

    // Switch through remaining tabs
    fireEvent.click(screen.getByRole("tab", { name: "Peers & Egress" }));
    expect(await screen.findByRole("heading", { name: "Per-provider egress" })).toBeTruthy();

    fireEvent.click(screen.getByRole("tab", { name: "Alerts & R2 Backup" }));
    expect(await screen.findByRole("heading", { name: "Telegram" })).toBeTruthy();
    expect(screen.getByRole("heading", { name: "Cloudflare R2" })).toBeTruthy();

    fireEvent.click(screen.getByRole("tab", { name: "Retention & Bench" }));
    expect(await screen.findByRole("heading", { name: "Nightly benchmark" })).toBeTruthy();

    fireEvent.click(screen.getByRole("tab", { name: "System & Import" }));
    expect(await screen.findByRole("heading", { name: "System & doctor" })).toBeTruthy();
  });
});
