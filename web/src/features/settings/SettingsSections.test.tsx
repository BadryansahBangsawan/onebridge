import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { R2Section, TelegramSection } from "./NotificationsSection";
import { PeersSection } from "./PeersSection";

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
  return render(<QueryClientProvider client={qc}>{ui}</QueryClientProvider>);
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

  it("shows inline Name validation error in AddPeerDialog and refreshes peer status after Test", async () => {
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

    // Test invalidates peer query so pill updates to Reachable
    fireEvent.click(screen.getByRole("button", { name: "Test" }));
    expect(await screen.findByText("Reachable")).toBeTruthy();

    // Add peer blank Name shows inline error
    fireEvent.click(screen.getByRole("button", { name: "Add peer" }));
    const dialog = screen.getByRole("dialog");
    expect(dialog.querySelector("form")).not.toBeNull();
    fireEvent.click(screen.getAllByRole("button", { name: "Add peer" }).at(-1) as HTMLElement);
    expect(await screen.findByText("Give the peer a name.")).toBeTruthy();
  });
});
