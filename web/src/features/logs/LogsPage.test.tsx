import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { Capabilities, RequestRow } from "../../lib/api";
import { ShellContext } from "../shell/ShellContext";
import { LogsPage } from "./LogsPage";

vi.mock("@tanstack/react-router", () => ({
  Link: ({ children, to, ...rest }: { children: ReactNode; to: string }) => (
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
  Object.defineProperty(window, "matchMedia", {
    writable: true,
    value: vi.fn().mockImplementation((query: string) => ({
      matches: true,
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    })),
  });
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  window.history.replaceState(null, "", "/ui/logs");
});

function jsonReply(status: number, body?: unknown) {
  return new Response(body === undefined ? null : JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

const CAPS: Capabilities = {
  browser_login: true,
  version: "0.1.5",
  auth: "loopback",
  api_base: "http://127.0.0.1:20198/v1",
  host_name: "mac",
};

const SAMPLE_ROW: RequestRow = {
  id: "req_abc",
  ts_ms: 1733550000000,
  model: "gemini/gemini-2.5-pro",
  provider: "gemini",
  account_id: "acc-1",
  account_name: "gem-main",
  key_id: "key-1",
  key_name: "omp-mac",
  status: "error",
  http_status: 429,
  error_code: "rate_limited",
  ttft_ms: 320,
  duration_ms: 1100,
  tokens: { in: 120, out: 40, cached: 30, reasoning: 10 },
  failovers: 1,
};

function renderLogs() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <ShellContext.Provider
        value={{ caps: CAPS, stream: "live", openDrawer: () => {}, openCommand: () => {} }}
      >
        <LogsPage />
      </ShellContext.Provider>
    </QueryClientProvider>,
  );
}

describe("LogsPage", () => {
  it("loads facets, keeps Error code/Status/Date range behind More filters, supports Failovers toggle, and renders routing path chips", async () => {
    const requestUrls: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string) => {
        if (path === "/api/admin/providers") {
          return jsonReply(200, [{ id: "gemini", kind: "gemini", display: "Gemini" }]);
        }
        if (path === "/api/admin/requests/facets") {
          return jsonReply(200, {
            accounts: [{ id: "acc-1", name: "gem-main", provider: "gemini" }],
            keys: [{ id: "key-1", name: "omp-mac" }],
            error_codes: ["rate_limited", "model_at_capacity"],
          });
        }
        if (path.startsWith("/api/admin/requests/req_")) {
          return jsonReply(200, {
            ...SAMPLE_ROW,
            path: [
              {
                provider: "gemini",
                account_id: "acc-0",
                account_name: "acc4",
                model: "gemini/gemini-2.5-pro",
                outcome: "failed",
                code: "quota",
                duration_ms: 210,
              },
              {
                provider: "gemini",
                account_id: "acc-1",
                account_name: "gem-main",
                model: "gemini/gemini-2.5-pro",
                outcome: "served",
                code: null,
                duration_ms: 890,
              },
            ],
            timeline: [
              { ts_ms: 1733550000000, offset_ms: 0, kind: "received", message: "Key omp-mac" },
              {
                ts_ms: 1733550000210,
                offset_ms: 210,
                kind: "error",
                account_name: "acc4",
                code: "quota",
                message: "Upstream 429",
              },
              { ts_ms: 1733550000320, offset_ms: 320, kind: "first_token", message: "SSE stream started" },
            ],
          });
        }
        if (path.startsWith("/api/admin/requests")) {
          requestUrls.push(path);
          return jsonReply(200, { items: [SAMPLE_ROW], next_cursor: null });
        }
        return jsonReply(404);
      }),
    );

    renderLogs();

    // Primary range segmented has only 15m/1h/24h/7d
    const rangeBar = screen.getByRole("tablist", { name: "Log timeframe" });
    expect(within(rangeBar).getByRole("tab", { name: "15m" })).toBeTruthy();
    expect(within(rangeBar).getByRole("tab", { name: "7d" })).toBeTruthy();
    expect(within(rangeBar).queryByRole("tab", { name: "All" })).toBeNull();
    expect(within(rangeBar).queryByRole("tab", { name: "Custom" })).toBeNull();

    // Error code is hidden until More filters is opened
    expect(screen.queryByLabelText("Error code")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /More filters/i }));

    const accountSelect = (await screen.findByLabelText("Account")) as HTMLSelectElement;
    const keySelect = (await screen.findByLabelText("API key")) as HTMLSelectElement;
    const errorSelect = (await screen.findByLabelText("Error code")) as HTMLSelectElement;

    await waitFor(() => expect(accountSelect.options.length).toBeGreaterThan(1));
    expect(keySelect.options.length).toBeGreaterThan(1);
    expect(errorSelect.options.length).toBeGreaterThan(1);

    // Toggle Failovers and select account, key, error code
    fireEvent.click(screen.getByRole("button", { name: "Failovers" }));
    fireEvent.change(accountSelect, { target: { value: "acc-1" } });
    fireEvent.change(keySelect, { target: { value: "key-1" } });
    fireEvent.change(errorSelect, { target: { value: "rate_limited" } });

    await waitFor(() => {
      const last = requestUrls.at(-1) ?? "";
      expect(last).toContain("failovers_only=true");
      expect(last).toContain("account_id=acc-1");
      expect(last).toContain("key_id=key-1");
      expect(last).toContain("error_code=rate_limited");
    });

    const params = new URLSearchParams(window.location.search);
    expect(params.get("failovers_only")).toBe("true");
    expect(params.get("account_id")).toBe("acc-1");
    expect(params.get("key_id")).toBe("key-1");
    expect(params.get("error_code")).toBe("rate_limited");

    // Request detail side panel shows Routing path chips, offset_ms timeline, and cached/reasoning tokens
    const detail = await screen.findByRole("complementary", { name: "Request details" });
    expect(await within(detail).findByText("acc4 · quota")).toBeTruthy();
    expect(within(detail).getByText("gem-main · 200")).toBeTruthy();
    expect(within(detail).getByText("+210 ms")).toBeTruthy();
    expect(within(detail).getByText(/30 cached · 10 reasoning/i)).toBeTruthy();
    expect(within(detail).getByRole("button", { name: "Copy ID" })).toBeTruthy();
    expect(within(detail).getByRole("link", { name: /Open gem-main/i })).toBeTruthy();

    // Clear resets filters and URL search params
    fireEvent.click(screen.getByRole("button", { name: "Clear" }));
    await waitFor(() => expect(window.location.search).toBe(""));
  });

  it("initializes filters and custom date range from URL search params and auto-opens More filters", async () => {
    window.history.replaceState(
      null,
      "",
      "/ui/logs?provider=gemini&account_id=acc-1&error_code=rate_limited&range=custom&since=1733500000000&until=1733586400000",
    );
    const requestUrls: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string) => {
        if (path === "/api/admin/providers") {
          return jsonReply(200, [{ id: "gemini", kind: "gemini", display: "Gemini" }]);
        }
        if (path === "/api/admin/requests/facets") {
          return jsonReply(200, {
            accounts: [{ id: "acc-1", name: "gem-main", provider: "gemini" }],
            keys: [],
            error_codes: ["rate_limited"],
          });
        }
        if (path.startsWith("/api/admin/requests")) {
          requestUrls.push(path);
          return jsonReply(200, { items: [], next_cursor: null });
        }
        return jsonReply(404);
      }),
    );

    renderLogs();

    await waitFor(() => {
      const first = requestUrls[0] ?? "";
      expect(first).toContain("provider=gemini");
      expect(first).toContain("account_id=acc-1");
      expect(first).toContain("error_code=rate_limited");
      expect(first).toContain("since_ms=1733500000000");
      expect(first).toContain("until_ms=1733586400000");
    });

    expect(screen.getByLabelText("From")).toBeTruthy();
    expect(screen.getByLabelText("To")).toBeTruthy();
  });

  it("offers only the older-requests control once the log has another page", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (path: string) => {
        if (path === "/api/admin/providers") return jsonReply(200, []);
        if (path === "/api/admin/requests/facets") {
          return jsonReply(200, { accounts: [], keys: [], error_codes: [] });
        }
        if (path.startsWith("/api/admin/requests")) {
          return jsonReply(200, { items: [SAMPLE_ROW], next_cursor: "cursor-2" });
        }
        return jsonReply(404);
      }),
    );

    renderLogs();

    expect(await screen.findByRole("button", { name: "Load older requests" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Newer requests" })).toBeNull();
  });
});
