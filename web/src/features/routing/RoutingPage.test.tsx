import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  Link,
  RouterProvider,
} from "@tanstack/react-router";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { Capabilities } from "../../lib/api";
import { ShellContext } from "../shell/ShellContext";
import { RoutingPage } from "./RoutingPage";

beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function showModal() {
    this.setAttribute("open", "");
  };
  HTMLDialogElement.prototype.close = function close() {
    this.removeAttribute("open");
  };
  // jsdom has no matchMedia; these tests run as a wide (desktop) screen.
  Object.defineProperty(window, "matchMedia", {
    writable: true,
    value: (query: string) => ({
      matches: true,
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => false,
    }),
  });
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const CAPS: Capabilities = {
  browser_login: true,
  version: "0.1.10",
  auth: "loopback",
  api_base: "http://127.0.0.1:20140/v1",
  host_name: "mac",
};

function jsonReply(status: number, body?: unknown) {
  return new Response(body === undefined ? null : JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function RoutingShell() {
  return (
    <ShellContext.Provider
      value={{ caps: CAPS, stream: "live", openDrawer: () => {}, openCommand: () => {} }}
    >
      <Link to="/keys">API keys</Link>
      <RoutingPage />
    </ShellContext.Provider>
  );
}

function renderRouting(qc?: QueryClient) {
  const client =
    qc ?? new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  const rootRoute = createRootRoute();
  const routeTree = rootRoute.addChildren([
    createRoute({ getParentRoute: () => rootRoute, path: "/routing", component: RoutingShell }),
    createRoute({
      getParentRoute: () => rootRoute,
      path: "/keys",
      component: () => <div>API keys page</div>,
    }),
    createRoute({
      getParentRoute: () => rootRoute,
      path: "/login",
      component: () => <div>Login page</div>,
    }),
  ]);
  const router = createRouter({
    routeTree,
    history: createMemoryHistory({ initialEntries: ["/routing"] }),
  });
  return {
    router,
    ...render(
      <QueryClientProvider client={client}>
        <RouterProvider router={router} />
      </QueryClientProvider>,
    ),
  };
}

const USAGE_BODY = {
  totals: {
    requests: 0,
    tokens_in: 0,
    tokens_out: 0,
    tokens_cached: 0,
    tokens_reasoning: 0,
    error_rate: 0,
  },
  daily: [],
  by_provider: [],
  by_model: [],
};

function stubRoutingApi() {
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: string, init?: RequestInit) => {
      if (input === "/api/admin/combos") {
        return jsonReply(200, [
          {
            name: "fast",
            mode: "fallback",
            stickiness: 0,
            steps: [{ model: "acme/alpha-chat", gone: false }],
            step_over: ["quota"],
            updated_at_ms: 1,
          },
          {
            name: "mixed",
            mode: "fallback",
            stickiness: 0,
            steps: [{ model: "acme/beta-flash", gone: false }],
            step_over: ["quota"],
            updated_at_ms: 1,
          },
        ]);
      }
      if (input === "/api/admin/combos/fast" && init?.method === "PUT") {
        const body = JSON.parse(String(init.body)) as Record<string, unknown>;
        return jsonReply(200, { name: "fast", ...body });
      }
      if (input === "/api/admin/models") {
        return jsonReply(200, [
          {
            id: "acme/alpha-chat",
            provider: "acme",
            upstream_id: "alpha-chat",
            display: "Alpha Chat",
            context: 128_000,
            caps: { tools: "yes", vision: "no", reasoning: "no" },
            status: "ok",
            new: false,
            gone: false,
            last_seen_ms: 1,
          },
          {
            id: "acme/beta-flash",
            provider: "acme",
            upstream_id: "beta-flash",
            display: "Beta Flash",
            context: 128_000,
            caps: { tools: "yes", vision: "no", reasoning: "no" },
            status: "ok",
            new: false,
            gone: false,
            last_seen_ms: 1,
          },
        ]);
      }
      if (input === "/api/admin/routing/policy") return jsonReply(404);
      if (input.startsWith("/api/admin/usage")) return jsonReply(200, USAGE_BODY);
      return jsonReply(200, []);
    }),
  );
}

describe("RoutingPage", () => {
  it("renders combos with GONE steps, inline combo editor with step_over chips, auto profiles, and Global Failover Policy form", async () => {
    let putComboBody: Record<string, unknown> | null = null;
    let putPolicyBody: Record<string, unknown> | null = null;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string, init?: RequestInit) => {
        if (input === "/api/admin/combos") {
          return jsonReply(200, [
            {
              name: "coding-free",
              mode: "fallback",
              stickiness: 0,
              steps: [
                { model: "commandcode/gpt-5.5", gone: false },
                { model: "freepi/glm-5.3-flash", gone: false },
              ],
              step_over: ["quota", "rate_limit", "capacity", "server_error"],
              stats: {
                requests_24h: 842,
                success_rate: 0.994,
                clients: 2,
                last_step_over: {
                  ts_ms: 1_700_000_000_000,
                  from: "commandcode/gpt-5.5",
                  to: "freepi/glm-5.3-flash",
                  code: "quota",
                },
              },
              used_by: ["omp-mac", "9router"],
              updated_at_ms: 1_700_000_000_000,
            },
            {
              name: "recommended-free",
              mode: "round-robin",
              stickiness: 2,
              steps: [
                { model: "freepi/glm-5.3-flash", gone: false },
                { model: "free/iceman-free", gone: true },
              ],
              step_over: ["quota", "rate_limit"],
              updated_at_ms: 1_700_000_000_000,
            },
          ]);
        }
        if (input === "/api/admin/combos/coding-free" && init?.method === "PUT") {
          putComboBody = JSON.parse(String(init.body)) as Record<string, unknown>;
          return jsonReply(200, { name: "coding-free", ...putComboBody });
        }
        if (input === "/api/admin/models") {
          return jsonReply(200, [
            {
              id: "commandcode/gpt-5.5",
              provider: "commandcode",
              upstream_id: "gpt-5.5",
              display: "GPT-5.5",
              context: 200_000,
              caps: { tools: "yes", vision: "no", reasoning: "yes" },
              status: "ok",
              new: false,
              gone: false,
              last_seen_ms: 1,
            },
            {
              id: "freepi/glm-5.3-flash",
              provider: "freepi",
              upstream_id: "glm-5.3-flash",
              display: "GLM-5.3 Flash",
              context: 128_000,
              caps: { tools: "yes", vision: "no", reasoning: "yes" },
              status: "ok",
              new: false,
              gone: false,
              last_seen_ms: 1,
            },
          ]);
        }
        if (input === "/api/admin/auto-profiles") {
          return jsonReply(200, [
            {
              name: "auto/coding",
              required: { tools: true, vision: false, reasoning: true, min_context: 128_000 },
              allow_providers: [],
              deny_providers: [],
              weights: { success: 0.5, ttft: 0.3, bench: 0.2 },
              candidates: [{ model: "freepi/glm-5.3-flash", score: 0.92 }],
              seed: true,
            },
          ]);
        }
        if (input === "/api/admin/aliases") {
          return jsonReply(200, [
            { id: "a1", kind: "prefix", provider: "gemini", from: "gsb/", to: "gemini/", source: "seed" },
          ]);
        }
        if (input === "/api/admin/routing/policy" && (!init || init.method === "GET")) {
          return jsonReply(200, {
            max_attempts: 4,
            failover_on: ["quota", "rate_limit", "capacity", "server_error", "auth"],
            first_token_only: true,
          });
        }
        if (input === "/api/admin/routing/policy" && init?.method === "PUT") {
          putPolicyBody = JSON.parse(String(init.body)) as Record<string, unknown>;
          return jsonReply(200, { ...putPolicyBody, first_token_only: true });
        }
        if (input.startsWith("/api/admin/usage")) {
          return jsonReply(200, {
            totals: {
              requests: 0,
              tokens_in: 0,
              tokens_out: 0,
              tokens_cached: 0,
              tokens_reasoning: 0,
              error_rate: 0,
            },
            daily: [],
            by_provider: [],
            by_model: [],
          });
        }
        return jsonReply(200, []);
      }),
    );

    const qc = new QueryClient({
      defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
    });
    renderRouting(qc);

    await waitFor(() => expect(screen.getAllByText("combo:coding-free").length).toBeGreaterThan(0));
    await waitFor(() => expect(screen.getAllByText("auto/coding").length).toBeGreaterThan(0));
    await waitFor(() => expect(screen.getAllByText("92").length).toBeGreaterThan(0));
    expect(screen.queryByText(/Failover only before first token/i)).toBeNull();
    expect(screen.getAllByText("GONE").length).toBeGreaterThan(0);

    // The inline editor appears with the combos; wait until the model catalog resolved
    // so Save is not refused as missing catalog steps.
    await screen.findByRole("button", { name: "Capacity" });
    await waitFor(() => expect(screen.queryByText(/Not in the catalog/i)).toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Capacity" }));
    fireEvent.click(screen.getByRole("button", { name: /Save combo/i }));
    await waitFor(() =>
      expect(putComboBody).toMatchObject({
        mode: "fallback",
        step_over: ["quota", "rate_limit", "server_error"],
      }),
    );

    // Switch to Global Failover Policy tab and save policy
    fireEvent.click(screen.getByRole("tab", { name: "Global Failover Policy" }));
    await waitFor(() =>
      expect(screen.getByText(/Failover only before first token \(enforced\)/i)).toBeTruthy(),
    );
    fireEvent.click(screen.getByRole("button", { name: "Auth / Banned" }));
    fireEvent.click(screen.getByRole("button", { name: /Save policy/i }));
    await waitFor(() =>
      expect(putPolicyBody).toEqual({
        max_attempts: 4,
        failover_on: ["quota", "rate_limit", "capacity", "server_error"],
      }),
    );
  });

  it("hides step_over chips and shows fallback notice on Global Failover Policy when talking to an older peer", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string) => {
        if (input === "/api/admin/combos") {
          return jsonReply(200, [
            {
              name: "legacy",
              mode: "fallback",
              stickiness: 0,
              steps: [{ model: "gemini/gemini-2.5-pro", gone: false }],
              updated_at_ms: 1,
            },
          ]);
        }
        if (input === "/api/admin/routing/policy") return jsonReply(404);
        if (input.startsWith("/api/admin/usage")) {
          return jsonReply(200, {
            totals: {
              requests: 0,
              tokens_in: 0,
              tokens_out: 0,
              tokens_cached: 0,
              tokens_reasoning: 0,
              error_rate: 0,
            },
            daily: [],
            by_provider: [],
            by_model: [],
          });
        }
        return jsonReply(200, []);
      }),
    );

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    renderRouting(qc);

    await waitFor(() => expect(screen.getAllByText("combo:legacy").length).toBeGreaterThan(0));
    expect(screen.queryByText(/Step over to next model on/i)).toBeNull();

    fireEvent.click(screen.getByRole("tab", { name: "Global Failover Policy" }));
    await waitFor(() => expect(screen.getByText(/isn't exposed on this host version yet/i)).toBeTruthy());
  });

  it("offers Delete inside the modal combo editor below 1280 px with the same confirmation", async () => {
    const deletes: string[] = [];
    vi.stubGlobal(
      "matchMedia",
      vi.fn((query: string) => ({
        matches: query !== "(min-width: 1280px)",
        media: query,
        onchange: null,
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        addListener: vi.fn(),
        removeListener: vi.fn(),
        dispatchEvent: vi.fn(),
      })),
    );
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string, init?: RequestInit) => {
        if (input === "/api/admin/combos") {
          return jsonReply(200, [
            {
              name: "fast",
              mode: "fallback",
              stickiness: 0,
              steps: [{ model: "acme/alpha-chat", gone: false }],
              updated_at_ms: 1,
            },
          ]);
        }
        if (input === "/api/admin/models") {
          return jsonReply(200, [
            {
              id: "acme/alpha-chat",
              provider: "acme",
              upstream_id: "alpha-chat",
              display: "Alpha Chat",
              context: 128_000,
              caps: { tools: "yes", vision: "no", reasoning: "no" },
              status: "ok",
              new: false,
              gone: false,
              last_seen_ms: 1,
            },
          ]);
        }
        if (input === "/api/admin/combos/fast" && init?.method === "DELETE") {
          deletes.push(input);
          return new Response(null, { status: 204 });
        }
        if (input === "/api/admin/routing/policy") return jsonReply(404);
        if (input.startsWith("/api/admin/usage")) {
          return jsonReply(200, {
            totals: {
              requests: 0,
              tokens_in: 0,
              tokens_out: 0,
              tokens_cached: 0,
              tokens_reasoning: 0,
              error_rate: 0,
            },
            daily: [],
            by_provider: [],
            by_model: [],
          });
        }
        return jsonReply(200, []);
      }),
    );

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    renderRouting(qc);

    await waitFor(() => expect(screen.getAllByText("combo:fast").length).toBeGreaterThan(0));
    fireEvent.click(screen.getAllByRole("button", { name: "Edit steps" })[0] as HTMLElement);
    const editor = await screen.findByRole("dialog", { name: "Edit combo:fast" });
    fireEvent.click(within(editor).getByRole("button", { name: "Delete fast" }));

    const confirm = await screen.findByRole("dialog", { name: "Delete combo?" });
    fireEvent.click(within(confirm).getByRole("button", { name: "Delete combo" }));
    await waitFor(() => expect(deletes).toEqual(["/api/admin/combos/fast"]));
  });

  it("opens exactly one New auto profile dialog and closes it with Cancel or Escape", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string) => {
        if (input === "/api/admin/auto-profiles") {
          return jsonReply(200, [
            {
              name: "auto/coding",
              required: { tools: true, vision: false, reasoning: true, min_context: 128_000 },
              allow_providers: [],
              deny_providers: [],
              weights: { success: 0.5, ttft: 0.3, bench: 0.2 },
              candidates: [{ model: "freepi/glm-5.3-flash", score: 0.92 }],
              seed: true,
            },
          ]);
        }
        if (input === "/api/admin/routing/policy") return jsonReply(404);
        if (input.startsWith("/api/admin/usage")) {
          return jsonReply(200, {
            totals: {
              requests: 0,
              tokens_in: 0,
              tokens_out: 0,
              tokens_cached: 0,
              tokens_reasoning: 0,
              error_rate: 0,
            },
            daily: [],
            by_provider: [],
            by_model: [],
          });
        }
        return jsonReply(200, []);
      }),
    );

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    renderRouting(qc);

    fireEvent.click(await screen.findByRole("button", { name: "New auto profile" }));
    await waitFor(() => expect(document.querySelectorAll("dialog[open]")).toHaveLength(1));
    const dialog = document.querySelector("dialog[open]") as HTMLElement;
    expect(within(dialog).getByText("New auto profile")).toBeTruthy();

    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(document.querySelectorAll("dialog[open]")).toHaveLength(0));

    fireEvent.click(screen.getByRole("button", { name: "New auto profile" }));
    const again = (await waitFor(() => {
      const dialogs = document.querySelectorAll("dialog[open]");
      expect(dialogs).toHaveLength(1);
      return dialogs[0] as HTMLElement;
    })) as HTMLElement;
    fireEvent(again, new Event("cancel", { bubbles: true, cancelable: true }));
    await waitFor(() => expect(document.querySelectorAll("dialog[open]")).toHaveLength(0));
  });

  it("asks before discarding combo edits when switching combos", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string) => {
        if (input === "/api/admin/combos") {
          return jsonReply(200, [
            {
              name: "fast",
              mode: "fallback",
              stickiness: 0,
              steps: [{ model: "acme/alpha-chat", gone: false }],
              step_over: ["quota"],
              updated_at_ms: 1,
            },
            {
              name: "mixed",
              mode: "fallback",
              stickiness: 0,
              steps: [{ model: "acme/beta-flash", gone: false }],
              step_over: ["quota"],
              updated_at_ms: 1,
            },
          ]);
        }
        if (input === "/api/admin/models") {
          return jsonReply(200, [
            {
              id: "acme/alpha-chat",
              provider: "acme",
              upstream_id: "alpha-chat",
              display: "Alpha Chat",
              context: 128_000,
              caps: { tools: "yes", vision: "no", reasoning: "no" },
              status: "ok",
              new: false,
              gone: false,
              last_seen_ms: 1,
            },
            {
              id: "acme/beta-flash",
              provider: "acme",
              upstream_id: "beta-flash",
              display: "Beta Flash",
              context: 128_000,
              caps: { tools: "yes", vision: "no", reasoning: "no" },
              status: "ok",
              new: false,
              gone: false,
              last_seen_ms: 1,
            },
          ]);
        }
        if (input === "/api/admin/routing/policy") return jsonReply(404);
        if (input.startsWith("/api/admin/usage")) {
          return jsonReply(200, {
            totals: {
              requests: 0,
              tokens_in: 0,
              tokens_out: 0,
              tokens_cached: 0,
              tokens_reasoning: 0,
              error_rate: 0,
            },
            daily: [],
            by_provider: [],
            by_model: [],
          });
        }
        return jsonReply(200, []);
      }),
    );

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    renderRouting(qc);

    await screen.findByRole("heading", { name: "combo:fast" });
    await screen.findByRole("button", { name: "Capacity" });
    await waitFor(() => expect(screen.queryByText(/Not in the catalog/i)).toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Capacity" }));

    fireEvent.click(screen.getAllByRole("button", { name: /combo:mixed/ })[0] as HTMLElement);
    let dialog = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Discard changes?" })).toBeNull());
    expect(screen.getByRole("heading", { name: "combo:fast" })).toBeTruthy();

    fireEvent.click(screen.getAllByRole("button", { name: /combo:mixed/ })[0] as HTMLElement);
    dialog = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Discard" }));
    expect(await screen.findByRole("heading", { name: "combo:mixed" })).toBeTruthy();
  });

  it("asks before closing the modal combo editor with edits", async () => {
    vi.stubGlobal(
      "matchMedia",
      vi.fn((query: string) => ({
        matches: query !== "(min-width: 1280px)",
        media: query,
        onchange: null,
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        addListener: vi.fn(),
        removeListener: vi.fn(),
        dispatchEvent: vi.fn(),
      })),
    );
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string) => {
        if (input === "/api/admin/combos") {
          return jsonReply(200, [
            {
              name: "fast",
              mode: "fallback",
              stickiness: 0,
              steps: [{ model: "acme/alpha-chat", gone: false }],
              updated_at_ms: 1,
            },
          ]);
        }
        if (input === "/api/admin/models") {
          return jsonReply(200, [
            {
              id: "acme/alpha-chat",
              provider: "acme",
              upstream_id: "alpha-chat",
              display: "Alpha Chat",
              context: 128_000,
              caps: { tools: "yes", vision: "no", reasoning: "no" },
              status: "ok",
              new: false,
              gone: false,
              last_seen_ms: 1,
            },
          ]);
        }
        if (input === "/api/admin/routing/policy") return jsonReply(404);
        if (input.startsWith("/api/admin/usage")) {
          return jsonReply(200, {
            totals: {
              requests: 0,
              tokens_in: 0,
              tokens_out: 0,
              tokens_cached: 0,
              tokens_reasoning: 0,
              error_rate: 0,
            },
            daily: [],
            by_provider: [],
            by_model: [],
          });
        }
        return jsonReply(200, []);
      }),
    );

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    renderRouting(qc);

    await waitFor(() => expect(screen.getAllByText("combo:fast").length).toBeGreaterThan(0));
    fireEvent.click(screen.getAllByRole("button", { name: "Edit steps" })[0] as HTMLElement);
    const editor = await screen.findByRole("dialog", { name: "Edit combo:fast" });
    fireEvent.click(within(editor).getByRole("button", { name: "Remove acme/alpha-chat" }));

    fireEvent.click(within(editor).getByRole("button", { name: "Cancel" }));
    let confirm = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(confirm).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Discard changes?" })).toBeNull());
    expect(screen.getByRole("dialog", { name: "Edit combo:fast" })).toBeTruthy();

    fireEvent.click(within(editor).getByRole("button", { name: "Cancel" }));
    confirm = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(confirm).getByRole("button", { name: "Discard" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Edit combo:fast" })).toBeNull());
  });

  it("refuses a New combo name that already exists without sending a PUT", async () => {
    let putCalls = 0;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string, init?: RequestInit) => {
        if (input === "/api/admin/combos") {
          return jsonReply(200, [
            {
              name: "fast",
              mode: "fallback",
              stickiness: 0,
              steps: [{ model: "acme/alpha-chat", gone: false }],
              updated_at_ms: 1,
            },
          ]);
        }
        if (input === "/api/admin/models") {
          return jsonReply(200, [
            {
              id: "acme/alpha-chat",
              provider: "acme",
              upstream_id: "alpha-chat",
              display: "Alpha Chat",
              context: 128_000,
              caps: { tools: "yes", vision: "no", reasoning: "no" },
              status: "ok",
              new: false,
              gone: false,
              last_seen_ms: 1,
            },
          ]);
        }
        if (input.startsWith("/api/admin/usage")) {
          return jsonReply(200, {
            totals: {
              requests: 0,
              tokens_in: 0,
              tokens_out: 0,
              tokens_cached: 0,
              tokens_reasoning: 0,
              error_rate: 0,
            },
            daily: [],
            by_provider: [],
            by_model: [],
          });
        }
        if (init?.method === "PUT") putCalls += 1;
        return jsonReply(200, []);
      }),
    );

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    renderRouting(qc);

    await waitFor(() => expect(screen.getAllByText("combo:fast").length).toBeGreaterThan(0));
    fireEvent.click(screen.getByRole("button", { name: "New combo" }));
    fireEvent.change(await screen.findByLabelText("Name"), { target: { value: "fast" } });
    fireEvent.change(screen.getByLabelText("Add a model from the catalog"), {
      target: { value: "acme/alpha-chat" },
    });
    fireEvent.click(screen.getByRole("button", { name: /Add step/i }));
    fireEvent.click(screen.getByRole("button", { name: /Save combo/i }));

    expect(await screen.findByText(/already exists/i)).toBeTruthy();
    expect(putCalls).toBe(0);
  });

  it("opens the combo editor without a modal on wide screens, so the inline editor takes input", async () => {
    vi.stubGlobal(
      "matchMedia",
      vi.fn((query: string) => ({
        matches: query === "(min-width: 1280px)",
        media: query,
        onchange: null,
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        addListener: vi.fn(),
        removeListener: vi.fn(),
        dispatchEvent: vi.fn(),
      })),
    );
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string) => {
        if (input === "/api/admin/routing/policy") return jsonReply(404);
        if (input.startsWith("/api/admin/usage")) return jsonReply(200, { rows: [] });
        return jsonReply(200, []);
      }),
    );

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const { container } = renderRouting(qc);

    await waitFor(() =>
      expect(screen.getAllByRole("button", { name: "New combo" }).length).toBeGreaterThan(0),
    );
    fireEvent.click(screen.getAllByRole("button", { name: "New combo" })[0] as HTMLElement);

    await waitFor(() => expect(screen.getAllByRole("textbox", { name: "Name" }).length).toBeGreaterThan(0));
    // A modal <dialog> makes the rest of the page inert even when CSS hides it, so on a wide
    // screen the hidden mobile editor must stay closed.
    expect(container.ownerDocument.querySelector("dialog[open]")).toBeNull();
  });
});

describe("RoutingPage unsaved-changes ways out", () => {
  it("asks before New combo replaces a dirty combo edit, including a dirty New combo form", async () => {
    stubRoutingApi();
    renderRouting();
    await screen.findByRole("heading", { name: "combo:fast" });
    await waitFor(() => expect(screen.queryByText(/Not in the catalog/i)).toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Capacity" }));

    fireEvent.click(screen.getAllByRole("button", { name: "New combo" })[0] as HTMLElement);
    let dialog = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Discard changes?" })).toBeNull());
    expect(screen.getByRole("heading", { name: "combo:fast" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Capacity" }).getAttribute("aria-pressed")).toBe("true");

    fireEvent.click(screen.getAllByRole("button", { name: "New combo" })[0] as HTMLElement);
    dialog = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Discard" }));
    const name = (await screen.findByLabelText("Name")) as HTMLInputElement;
    expect(name.value).toBe("");

    fireEvent.change(name, { target: { value: "fresh" } });
    fireEvent.click(screen.getAllByRole("button", { name: "New combo" })[0] as HTMLElement);
    dialog = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Discard changes?" })).toBeNull());
    expect((screen.getByLabelText("Name") as HTMLInputElement).value).toBe("fresh");

    fireEvent.click(screen.getAllByRole("button", { name: "New combo" })[0] as HTMLElement);
    dialog = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Discard" }));
    await waitFor(() => expect((screen.getByLabelText("Name") as HTMLInputElement).value).toBe(""));
  });

  it("asks before switching Routing tabs or following the Auto panel's aliases link with dirty combo edits", async () => {
    stubRoutingApi();
    renderRouting();
    await screen.findByRole("heading", { name: "combo:fast" });
    await waitFor(() => expect(screen.queryByText(/Not in the catalog/i)).toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Capacity" }));

    // The Auto panel's own link to Aliases asks first; Cancel keeps the edit, Discard switches tab.
    fireEvent.click(screen.getByRole("button", { name: /All \d+ aliases/ }));
    let dialog = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Discard changes?" })).toBeNull());
    expect(screen.getByRole("tab", { name: /^Combos & Auto/ }).getAttribute("aria-selected")).toBe("true");
    expect(screen.getByRole("button", { name: "Capacity" }).getAttribute("aria-pressed")).toBe("true");

    fireEvent.click(screen.getByRole("button", { name: /All \d+ aliases/ }));
    dialog = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Discard" }));
    expect((await screen.findAllByRole("button", { name: "Add alias" })).length).toBeGreaterThan(0);
    expect(screen.getByRole("tab", { name: /^Aliases & Prefixes/ }).getAttribute("aria-selected")).toBe(
      "true",
    );

    // The desktop tab control asks first; Cancel keeps the edit and Discard switches tab.
    fireEvent.click(screen.getByRole("tab", { name: /^Combos & Auto/ }));
    await screen.findByRole("heading", { name: "combo:fast" });
    fireEvent.click(screen.getByRole("button", { name: "Capacity" }));
    fireEvent.click(screen.getByRole("tab", { name: /^Aliases & Prefixes/ }));
    dialog = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Discard changes?" })).toBeNull());
    expect(screen.getByRole("button", { name: "Capacity" }).getAttribute("aria-pressed")).toBe("true");

    fireEvent.click(screen.getByRole("tab", { name: /^Aliases & Prefixes/ }));
    dialog = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Discard" }));
    expect((await screen.findAllByRole("button", { name: "Add alias" })).length).toBeGreaterThan(0);
    expect(screen.getByRole("tab", { name: /^Aliases & Prefixes/ }).getAttribute("aria-selected")).toBe(
      "true",
    );

    // The mobile tab control also asks first.
    fireEvent.click(screen.getByRole("tab", { name: /^Combos & Auto/ }));
    await screen.findByRole("heading", { name: "combo:fast" });
    fireEvent.click(screen.getByRole("button", { name: "Capacity" }));
    fireEvent.click(screen.getByRole("tab", { name: "Auto (0)" }));
    dialog = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Discard changes?" })).toBeNull());
    expect(screen.getByRole("button", { name: "Capacity" }).getAttribute("aria-pressed")).toBe("true");

    fireEvent.click(screen.getByRole("tab", { name: "Policy" }));
    dialog = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Discard" }));
    expect(await screen.findByText(/Failover only before first token/i)).toBeTruthy();
    await waitFor(() =>
      expect(screen.getByRole("tab", { name: "Policy" }).getAttribute("aria-selected")).toBe("true"),
    );
  });

  it("asks before opening New auto profile with dirty combo edits", async () => {
    stubRoutingApi();
    renderRouting();
    await screen.findByRole("heading", { name: "combo:fast" });
    await waitFor(() => expect(screen.queryByText(/Not in the catalog/i)).toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Capacity" }));

    fireEvent.click(screen.getByRole("button", { name: "New auto profile" }));
    let dialog = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Discard changes?" })).toBeNull());
    expect(screen.getByRole("heading", { name: "combo:fast" })).toBeTruthy();
    expect(document.querySelectorAll("dialog[open]")).toHaveLength(0);

    fireEvent.click(screen.getByRole("button", { name: "New auto profile" }));
    dialog = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Discard" }));
    await waitFor(() => {
      const dialogs = document.querySelectorAll("dialog[open]");
      expect(dialogs).toHaveLength(1);
      expect(within(dialogs[0] as HTMLElement).getByText("New auto profile")).toBeTruthy();
    });
    expect(await screen.findByRole("button", { name: "Remove acme/alpha-chat" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Capacity" }).getAttribute("aria-pressed")).toBe("false");
  });

  it("asks before leaving Routing with dirty combo edits, keeps them on Cancel, and leaves on Discard", async () => {
    stubRoutingApi();
    const { router } = renderRouting();
    await screen.findByRole("heading", { name: "combo:fast" });
    await waitFor(() => expect(screen.queryByText(/Not in the catalog/i)).toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Capacity" }));

    fireEvent.click(screen.getByRole("link", { name: "API keys" }));
    let dialog = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Discard changes?" })).toBeNull());
    expect(router.state.location.pathname).toBe("/routing");
    expect(screen.getByRole("button", { name: "Capacity" }).getAttribute("aria-pressed")).toBe("true");

    fireEvent.click(screen.getByRole("link", { name: "API keys" }));
    dialog = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Discard" }));
    await screen.findByText("API keys page");
    await waitFor(() => expect(router.state.location.pathname).toBe("/keys"));
  });

  it("leaves Routing at once when the combo editor is saved, and lets /login through while dirty", async () => {
    stubRoutingApi();
    const { router } = renderRouting();
    await screen.findByRole("heading", { name: "combo:fast" });
    await waitFor(() => expect(screen.queryByText(/Not in the catalog/i)).toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Capacity" }));
    fireEvent.click(screen.getByRole("button", { name: /Save combo/i }));
    expect(await screen.findByText("Combo saved.")).toBeTruthy();

    void router.navigate({ to: "/login" });
    await screen.findByText("Login page");
    expect(screen.queryByRole("dialog", { name: "Discard changes?" })).toBeNull();
  });

  it("leaves Routing at once when the combo editor is clean", async () => {
    stubRoutingApi();
    renderRouting();
    await screen.findByRole("heading", { name: "combo:fast" });
    await waitFor(() => expect(screen.queryByText(/Not in the catalog/i)).toBeNull());
    fireEvent.click(screen.getByRole("link", { name: "API keys" }));
    await screen.findByText("API keys page");
    expect(screen.queryByRole("dialog", { name: "Discard changes?" })).toBeNull();
  });
});
