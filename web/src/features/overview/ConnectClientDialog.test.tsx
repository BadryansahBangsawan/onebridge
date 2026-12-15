import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { Capabilities } from "../../lib/api";
import { ShellContext } from "../shell/ShellContext";
import { ConnectClientDialog } from "./ConnectClientDialog";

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
  api_base: "https://onebridge.example.com/v1",
  host_name: "bbserver",
};

function jsonReply(body: unknown) {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "content-type": "application/json" },
  });
}

describe("ConnectClientDialog", () => {
  it("renders real api_base, masks key id without ever printing secrets, switches snippet tabs, and toggles API docs", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string) => {
        if (input === "/api/admin/keys") {
          return jsonReply([
            {
              id: "key-abc-c21e",
              name: "9router-bbserver",
              scopes: [{ kind: "pool" }],
              created_at_ms: 1,
              last_used_at_ms: null,
              revoked_at_ms: null,
            },
            {
              id: "key-revoked-9999",
              name: "old-key",
              scopes: [{ kind: "pool" }],
              created_at_ms: 1,
              last_used_at_ms: null,
              revoked_at_ms: 2,
            },
          ]);
        }
        if (input === "/api/admin/combos") {
          return jsonReply([
            { name: "coding-free", mode: "fallback", stickiness: 0, steps: [], updated_at_ms: 1 },
          ]);
        }
        if (input === "/api/admin/auto-profiles") {
          return jsonReply([
            {
              name: "auto/coding",
              required: { tools: true, vision: false, reasoning: false, min_context: 0 },
              allow_providers: [],
              deny_providers: [],
              weights: { success: 0.5, ttft: 0.3, bench: 0.2 },
              candidates: [],
              seed: true,
            },
          ]);
        }
        return jsonReply([]);
      }),
    );

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const onClose = vi.fn();
    render(
      <QueryClientProvider client={qc}>
        <ShellContext.Provider
          value={{ caps: CAPS, stream: "live", openDrawer: () => {}, openCommand: () => {} }}
        >
          <ConnectClientDialog open onClose={onClose} />
        </ShellContext.Provider>
      </QueryClientProvider>,
    );

    expect(screen.getByText("https://onebridge.example.com/v1")).toBeTruthy();
    const keySelect = (await screen.findByLabelText("API key")) as HTMLSelectElement;
    expect(keySelect.options).toHaveLength(1);
    expect(keySelect.options[0]?.textContent).toBe("9router-bbserver");

    await waitFor(() => expect(screen.getByText(/ob_····c21e/)).toBeTruthy());
    expect(screen.getByText(/combo:coding-free/)).toBeTruthy();

    // Switch to MCP tab and confirm origin/mcp URL
    fireEvent.click(screen.getByRole("tab", { name: "MCP (/mcp)" }));
    expect(screen.getByText(/https:\/\/onebridge\.example\.com\/mcp/)).toBeTruthy();

    // Toggle inline Full API docs reference
    fireEvent.click(screen.getByRole("button", { name: /Full API docs/i }));
    expect(screen.getByText(/OneBridge endpoints on this host/i)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("points a first-time user to the API keys page in both the link and the snippet placeholder", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => jsonReply([])),
    );
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ShellContext.Provider
          value={{ caps: CAPS, stream: "live", openDrawer: () => {}, openCommand: () => {} }}
        >
          <ConnectClientDialog open onClose={() => {}} />
        </ShellContext.Provider>
      </QueryClientProvider>,
    );

    const link = await screen.findByRole("link", { name: "API keys" });
    expect(link.getAttribute("href")).toBe("/keys");
    await waitFor(() => expect(screen.getByText(/<create-key-in-api-keys>/)).toBeTruthy());
    expect(screen.queryByText(/settings/i)).toBeNull();
  });
});
