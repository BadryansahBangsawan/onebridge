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
import type { Account, BenchRun, Model, Provider, SystemPrompt } from "../../lib/api";
import { ShellContext } from "../shell/ShellContext";
import { ModelsPage } from "./ModelsPage";

const PROVIDERS: Provider[] = ["prov-a", "prov-b", "prov-c", "prov-d", "prov-e"].map((id, idx) => ({
  id,
  kind: "openai-compat",
  display: `Provider ${idx + 1}`,
  enabled: true,
  health: "healthy",
  accounts_ready: 1,
  accounts_total: 1,
  models: 1,
  endpoint: `/p/${id}/v1`,
  strategy: "rotate",
  gates: { rpm: 60, concurrency: 4, queue_wait_ms: 30_000, min_interval_ms: 0 },
  settings: {},
  removable: true,
}));

const ACCOUNTS: Account[] = [
  {
    id: "acc-1",
    provider: "prov-a",
    name: "acc1",
    label: "Main A",
    group: "",
    plan: "pro",
    priority: 1,
    status: "active",
    status_reason: "",
    quota: [],
    details: {},
    proxy_url_set: false,
    secret_hint: "1234",
    created_at_ms: 1_700_000_000_000,
  },
];

const MODELS: Model[] = [
  ...PROVIDERS.map((p, idx) => ({
    id: `${p.id}/model-1`,
    provider: p.id,
    upstream_id: "model-1",
    display: `${p.display} Model`,
    context: 128_000,
    caps: { tools: "yes" as const, vision: "unknown" as const, reasoning: "unknown" as const },
    status: "ok" as const,
    new: idx === 1,
    gone: idx === 4,
    last_seen_ms: 1_700_000_000_000,
  })),
  {
    id: "prov-a/model-2",
    provider: "prov-a",
    upstream_id: "model-2",
    display: "Provider 1 Model Two",
    context: 64_000,
    caps: null,
    status: "ok",
    new: false,
    gone: false,
    last_seen_ms: 1_700_000_000_000,
    health: "unhealthy",
    health_reason: "api_error",
    health_checked_ms: 1_700_000_000_000,
    listed: false,
  },
];

const BENCH_RUNS: BenchRun[] = [
  {
    id: "run-1",
    model: "model-1",
    provider: "prov-a",
    started_ms: 1_700_000_000_000,
    score_total: 88,
    scores: { tools: 90, json: 85, code: 90, math: 85, format: 90 },
    ttft_ms: null as unknown as number,
    tokens_per_s: 42,
    tokens_used: 320,
  },
];

const PROMPTS: SystemPrompt[] = [
  {
    id: "sp-1",
    target_kind: "model",
    target: "prov-a/model-1",
    mode: "prepend",
    text: "Be concise.",
    enabled: true,
    version: 3,
    updated_at_ms: 1_700_000_000_000,
  },
];

beforeAll(() => {
  Object.defineProperty(window, "innerWidth", { value: 1440, writable: true });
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

function stubApi(overrides: Record<string, (init?: RequestInit) => Response> = {}) {
  return vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = String(input);
    for (const [pattern, fn] of Object.entries(overrides)) {
      if (url.includes(pattern)) return fn(init);
    }
    const json = (data: unknown) =>
      new Response(JSON.stringify(data), { status: 200, headers: { "content-type": "application/json" } });
    if (url.includes("/api/admin/models/test")) {
      return json({
        ok: true,
        model: "prov-a/model-1",
        account_id: "acc-1",
        ttft_ms: 820,
        latency_ms: 1400,
        tokens_per_s: 46,
        sample: "Hello from OneBridge!",
      });
    }
    if (url.includes("/api/admin/bench/run")) return json({ queued: 2 });
    if (url.includes("/api/admin/models")) return json(MODELS);
    if (url.includes("/api/admin/providers")) return json(PROVIDERS);
    if (url.includes("/api/admin/accounts")) return json(ACCOUNTS);
    if (url.includes("/api/admin/bench")) return json(BENCH_RUNS);
    if (url.includes("/api/admin/auto-profiles")) return json([]);
    if (url.includes("/api/admin/combos")) return json([]);
    if (url.includes("/api/admin/system-prompts")) return json(PROMPTS);
    if (url.includes("/api/admin/usage"))
      return json({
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
    return json([]);
  });
}

function ModelsShell() {
  return (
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
      <Link to="/keys">API keys</Link>
      <ModelsPage />
    </ShellContext.Provider>
  );
}

function renderModels() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const rootRoute = createRootRoute();
  const routeTree = rootRoute.addChildren([
    createRoute({ getParentRoute: () => rootRoute, path: "/models", component: ModelsShell }),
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
    history: createMemoryHistory({ initialEntries: ["/models"] }),
  });
  return {
    router,
    ...render(
      <QueryClientProvider client={qc}>
        <RouterProvider router={router} />
      </QueryClientProvider>,
    ),
  };
}

describe("ModelsPage", () => {
  it("renders provider-only tabs, PROMPT/NEW/GONE badges, synced summary, bench score, and a single inspector", async () => {
    stubApi();
    renderModels();

    expect((await screen.findAllByText("Provider 5")).length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByRole("region", { name: /^Inspect / })).toHaveLength(1);
    expect(screen.getAllByText("88").length).toBeGreaterThanOrEqual(1);
    expect(screen.queryByText(/synced · 1 new · 1 gone/)).toBeNull();

    // Auto / Combos / Aliases tabs were removed from ModelsPage
    const providerBar = screen.getAllByRole("tablist", {
      name: "Filter models by provider",
    })[0] as HTMLElement;
    expect(within(providerBar).queryByRole("tab", { name: /^Auto/ })).toBeNull();
    expect(within(providerBar).queryByRole("tab", { name: /^Combos/ })).toBeNull();
    expect(within(providerBar).queryByRole("tab", { name: /^Aliases/ })).toBeNull();

    // PROMPT / NEW / GONE badges render in the catalog
    const catalog = screen.getByRole("region", { name: "Model catalog" });
    expect(within(catalog).getByText("PROMPT")).toBeTruthy();
    expect(within(catalog).getByText("NEW")).toBeTruthy();
    expect(within(catalog).getByText("GONE")).toBeTruthy();
    // A model the health sweep hides from clients is still listed here, with its reason.
    const hidden = within(catalog).getByText("HIDDEN").parentElement as HTMLElement;
    expect(hidden.getAttribute("title")).toMatch(/^Hidden · Unhealthy \(api_error\) · checked /);
  });

  it("opens the Run bench dialog from the header button and queues a run", async () => {
    const fetchSpy = stubApi();
    renderModels();
    await screen.findByRole("region", { name: "Model catalog" });

    fireEvent.click(screen.getAllByRole("button", { name: "Run bench" })[0] as HTMLElement);
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByRole("heading", { name: "Run benchmark" })).toBeTruthy();

    fireEvent.click(within(dialog).getByRole("button", { name: "Queue run" }));
    expect(await screen.findByText(/Queued 2 benchmark runs/)).toBeTruthy();
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/admin/bench/run",
      expect.objectContaining({ method: "POST" }),
    );
  });

  it("runs model test with account selector, shows live answer stats, and isolates drafts/errors per model", async () => {
    let failTest = false;
    const testPayloads: unknown[] = [];
    stubApi({
      "/api/admin/models/test": (init) => {
        testPayloads.push(JSON.parse(String(init?.body ?? "{}")));
        if (failTest) {
          return new Response(
            JSON.stringify({ error: { code: "upstream_failed", message: "Model 1 failed" } }),
            {
              status: 502,
              headers: { "content-type": "application/json" },
            },
          );
        }
        return new Response(
          JSON.stringify({
            ok: true,
            model: "prov-a/model-1",
            account_id: "acc-1",
            ttft_ms: 820,
            latency_ms: 1400,
            tokens_per_s: 46,
            sample: "Hello from OneBridge!",
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      },
      "/api/admin/system-prompts": () =>
        new Response(JSON.stringify([]), { status: 200, headers: { "content-type": "application/json" } }),
    });
    renderModels();

    const catalog = await screen.findByRole("region", { name: "Model catalog" });
    await within(catalog).findByText("Provider 1 Model");

    const inspector = screen.getByRole("region", { name: /^Inspect / });
    const accountSelect = within(inspector).getByLabelText("Test account") as HTMLSelectElement;
    await waitFor(() => expect(accountSelect.options.length).toBeGreaterThan(1));
    fireEvent.change(accountSelect, { target: { value: "acc-1" } });

    fireEvent.click(within(inspector).getByRole("button", { name: /^Run$/ }));
    expect(await within(inspector).findByText("Hello from OneBridge!")).toBeTruthy();
    expect(within(inspector).getByText("46 tok/s")).toBeTruthy();
    expect(within(inspector).getByText(/Main A · Provider 1/)).toBeTruthy();
    expect(testPayloads[0]).toMatchObject({ model: "prov-a/model-1", account_id: "acc-1" });

    // Trigger failure on model-1, switch to model-2 and ensure error does not leak
    failTest = true;
    fireEvent.click(within(inspector).getByRole("button", { name: /^Run$/ }));
    expect(await screen.findByText(/Model 1 failed/)).toBeTruthy();

    fireEvent.click(within(catalog).getByText("Provider 1 Model Two"));
    await waitFor(() => {
      expect(screen.queryByText(/Model 1 failed/)).toBeNull();
    });

    // Switch to Prompt tab, insert variable, type draft on model-2, then switch back to model-1
    fireEvent.click(within(inspector).getByRole("tab", { name: "Prompt" }));
    const textarea = (await screen.findByPlaceholderText(
      /You are a coding assistant/,
    )) as HTMLTextAreaElement;
    fireEvent.change(textarea, { target: { value: "Prompt for model 2" } });
    fireEvent.click(within(inspector).getByRole("button", { name: "{{date}}" }));
    expect(textarea.value).toBe("Prompt for model 2 {{date}}");

    fireEvent.click(within(catalog).getByText("Provider 1 Model"));
    const confirm = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(confirm).getByRole("button", { name: "Discard" }));
    const nextTextarea = (await screen.findByPlaceholderText(
      /You are a coding assistant/,
    )) as HTMLTextAreaElement;
    expect(nextTextarea.value).toBe("");
  });

  it("handles null ttft_ms in inspector Bench tab and renders score breakdown + Run bench button", async () => {
    stubApi();
    renderModels();
    await screen.findByRole("region", { name: "Model catalog" });

    const inspector = screen.getByRole("region", { name: /^Inspect / });
    fireEvent.click(within(inspector).getByRole("tab", { name: "Bench" }));
    expect(await within(inspector).findByRole("button", { name: /Run bench/i })).toBeTruthy();
    expect(within(inspector).getByText("Tools")).toBeTruthy();
  });

  it("shows Overridden badge in the table, saves manual overrides, and resets to synced values", async () => {
    let modelState = {
      id: "prov-a/z-ai/glm-5.3-flash",
      provider: "prov-a",
      upstream_id: "z-ai/glm-5.3-flash",
      display: "GLM Synced",
      context: 128_000,
      caps: { tools: "unknown" as const, vision: "no" as const, reasoning: "unknown" as const },
      status: "ok" as const,
      new: false,
      gone: false,
      overridden: false,
      last_seen_ms: 1_700_000_000_000,
    };
    const calls: { method: string; url: string; body?: unknown }[] = [];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      const json = (data: unknown, status = 200) =>
        status === 204
          ? new Response(null, { status: 204 })
          : new Response(JSON.stringify(data), {
              status,
              headers: { "content-type": "application/json" },
            });

      if (url.includes("/api/admin/models/prov-a/z-ai%2Fglm-5.3-flash/override") && method === "DELETE") {
        calls.push({ method, url });
        modelState = {
          ...modelState,
          display: "GLM Synced",
          context: 128_000,
          caps: { tools: "unknown", vision: "no", reasoning: "unknown" },
          overridden: false,
        };
        return json(null, 204);
      }
      if (url.includes("/api/admin/models/prov-a/z-ai%2Fglm-5.3-flash") && method === "PATCH") {
        const body = JSON.parse(String(init?.body));
        calls.push({ method, url, body });
        modelState = {
          ...modelState,
          display: body.display ?? modelState.upstream_id,
          context: body.context ?? undefined,
          caps: body.caps ?? modelState.caps,
          overridden: true,
        };
        return json(modelState);
      }
      if (url.includes("/api/admin/models")) return json([modelState]);
      if (url.includes("/api/admin/providers")) return json(PROVIDERS);
      if (url.includes("/api/admin/accounts")) return json(ACCOUNTS);
      if (url.includes("/api/admin/bench")) return json([]);
      if (url.includes("/api/admin/auto-profiles")) return json([]);
      if (url.includes("/api/admin/combos")) return json([]);
      if (url.includes("/api/admin/system-prompts")) return json([]);
      if (url.includes("/api/admin/usage")) {
        return json({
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
      return json([]);
    });

    renderModels();
    const catalog = await screen.findByRole("region", { name: "Model catalog" });
    expect(within(catalog).queryByText("Overridden")).toBeNull();

    const inspector = screen.getByRole("region", { name: /^Inspect / });
    fireEvent.click(within(inspector).getByRole("tab", { name: "Override" }));

    // Invalid context keeps input and blocks PATCH
    const contextInput = within(inspector).getByLabelText("Context window") as HTMLInputElement;
    fireEvent.change(contextInput, { target: { value: "-5" } });
    fireEvent.click(within(inspector).getByRole("button", { name: "Save override" }));
    expect(await within(inspector).findByText(/positive whole number/i)).toBeTruthy();
    expect(contextInput.value).toBe("-5");
    expect(calls).toHaveLength(0);

    // Valid override saves via PATCH with URL-encoded upstream_id
    const displayInput = within(inspector).getByLabelText("Display name") as HTMLInputElement;
    fireEvent.change(displayInput, { target: { value: "GLM Custom" } });
    fireEvent.change(contextInput, { target: { value: "200000" } });
    const toolsGroup = within(inspector).getByRole("tablist", { name: "Tools capability" });
    fireEvent.click(within(toolsGroup).getByRole("tab", { name: "Yes" }));
    fireEvent.click(within(inspector).getByRole("button", { name: "Save override" }));

    await waitFor(() => expect(calls).toHaveLength(1));
    expect(calls[0]).toMatchObject({
      method: "PATCH",
      url: "/api/admin/models/prov-a/z-ai%2Fglm-5.3-flash",
      body: {
        display: "GLM Custom",
        context: 200_000,
        caps: { tools: "yes", vision: "no", reasoning: "unknown" },
      },
    });
    expect(await within(catalog).findByText("Overridden")).toBeTruthy();

    // Reset to synced values sends DELETE and removes Overridden badge
    fireEvent.click(within(inspector).getByRole("button", { name: /Reset to synced/i }));
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(calls[1]).toEqual({
      method: "DELETE",
      url: "/api/admin/models/prov-a/z-ai%2Fglm-5.3-flash/override",
    });
    await waitFor(() => expect(within(catalog).queryByText("Overridden")).toBeNull());
  });
});

// docs/specs/remove-model.md
describe("ModelsPage remove", () => {
  type Row = Model & { removed?: boolean };
  const row = (upstream: string, extra: Partial<Row> = {}): Row => ({
    id: `prov-a/${upstream}`,
    provider: "prov-a",
    upstream_id: upstream,
    display: upstream,
    context: 128_000,
    caps: null,
    status: "ok",
    new: false,
    gone: false,
    removed: false,
    last_seen_ms: 1_700_000_000_000,
    listed: true,
    ...extra,
  });

  function stubCatalog(initial: Row[]) {
    let rows = initial;
    const calls: { method: string; url: string; body?: string }[] = [];
    const json = (data: unknown, status = 200) =>
      status === 204
        ? new Response(null, { status: 204 })
        : new Response(JSON.stringify(data), { status, headers: { "content-type": "application/json" } });
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      if (url.startsWith("/api/admin/models/") && method !== "GET") {
        calls.push({ method, url, body: init?.body ? String(init.body) : undefined });
        if (url.endsWith("/remove-gone")) {
          const gone = rows.filter((m) => m.gone && !m.removed).length;
          rows = rows.map((m) => (m.gone ? { ...m, removed: true, gone: false, listed: false } : m));
          return json({ removed: gone });
        }
        const upstream = decodeURIComponent(url.split("/")[5] ?? "");
        if (url.endsWith("/restore")) {
          rows = rows.map((m) => (m.upstream_id === upstream ? { ...m, removed: false, new: true } : m));
        } else if (method === "DELETE") {
          rows = rows.map((m) =>
            m.upstream_id === upstream ? { ...m, removed: true, gone: false, listed: false } : m,
          );
        }
        return json(null, 204);
      }
      if (url.includes("/api/admin/models")) return json(rows);
      if (url.includes("/api/admin/providers")) return json(PROVIDERS);
      if (url.includes("/api/admin/accounts")) return json(ACCOUNTS);
      if (url.includes("/api/admin/usage"))
        return json({ totals: {}, daily: [], by_provider: [], by_model: [] });
      return json([]);
    });
    return calls;
  }

  it("removes the inspected model after a confirmation that names it, and leaves it out of the list", async () => {
    const calls = stubCatalog([
      row("live"),
      row("thinkingmachines/inkling"),
      row("trash", { removed: true }),
    ]);
    renderModels();
    const catalog = await screen.findByRole("region", { name: "Model catalog" });
    expect(within(catalog).queryByText("trash")).toBeNull();

    fireEvent.click(within(catalog).getByText("thinkingmachines/inkling"));
    const inspector = screen.getByRole("region", { name: "Inspect prov-a/thinkingmachines/inkling" });
    fireEvent.click(within(inspector).getByRole("button", { name: "Remove model" }));
    let dialog = await screen.findByRole("dialog", { name: "Remove model?" });
    expect(within(dialog).getByText("prov-a/thinkingmachines/inkling")).toBeTruthy();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(calls).toHaveLength(0);

    fireEvent.click(within(inspector).getByRole("button", { name: "Remove model" }));
    dialog = await screen.findByRole("dialog", { name: "Remove model?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove model" }));
    await waitFor(() =>
      expect(calls).toEqual([
        { method: "DELETE", url: "/api/admin/models/prov-a/thinkingmachines%2Finkling", body: undefined },
      ]),
    );
    await waitFor(() => expect(within(catalog).queryByText("thinkingmachines/inkling")).toBeNull());
    expect(within(catalog).getByText("live")).toBeTruthy();
  });

  it("removes every gone model in one confirmed step", async () => {
    const calls = stubCatalog([row("live"), row("old-a", { gone: true }), row("old-b", { gone: true })]);
    renderModels();
    const catalog = await screen.findByRole("region", { name: "Model catalog" });
    fireEvent.click(await screen.findByRole("button", { name: "Remove all gone (2)" }));
    const dialog = await screen.findByRole("dialog", { name: "Remove 2 gone models?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove 2 models" }));
    await waitFor(() =>
      expect(calls).toEqual([{ method: "POST", url: "/api/admin/models/remove-gone", body: "{}" }]),
    );
    await waitFor(() => expect(within(catalog).queryByText("old-a")).toBeNull());
    expect(screen.queryByRole("button", { name: /Remove all gone/ })).toBeNull();
  });

  it("lists removed models under the Removed filter and restores one", async () => {
    const calls = stubCatalog([row("live"), row("trash", { removed: true, listed: false })]);
    renderModels();
    await screen.findByRole("region", { name: "Model catalog" });
    fireEvent.change(screen.getByLabelText("Model state"), { target: { value: "removed" } });
    const catalog = screen.getByRole("region", { name: "Model catalog" });
    expect(within(catalog).queryByText("live")).toBeNull();
    expect(within(catalog).getByText("trash")).toBeTruthy();
    // The Removed status says it; a HIDDEN badge on top would repeat it.
    expect(within(catalog).queryByText("HIDDEN")).toBeNull();

    fireEvent.click(within(catalog).getByRole("button", { name: "Restore trash" }));
    await waitFor(() =>
      expect(calls).toEqual([
        { method: "POST", url: "/api/admin/models/prov-a/trash/restore", body: undefined },
      ]),
    );
    expect(await screen.findByText("Nothing removed")).toBeTruthy();
  });
});

describe("ModelsPage stable listing and bulk select", () => {
  type Row = Model & { removed?: boolean; stable?: boolean };
  const row = (upstream: string, extra: Partial<Row> = {}): Row => ({
    id: `prov-a/${upstream}`,
    provider: "prov-a",
    upstream_id: upstream,
    display: upstream,
    context: 128_000,
    caps: null,
    status: "ok",
    new: false,
    gone: false,
    removed: false,
    stable: false,
    last_seen_ms: 1_700_000_000_000,
    listed: true,
    ...extra,
  });

  function stubCatalog(initial: Row[], mode: "stable" | "all" = "stable") {
    let rows = initial;
    let listing = mode;
    const calls: { method: string; url: string; body?: unknown }[] = [];
    const json = (data: unknown, status = 200) =>
      status === 204
        ? new Response(null, { status: 204 })
        : new Response(JSON.stringify(data), { status, headers: { "content-type": "application/json" } });
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      const body = init?.body ? JSON.parse(String(init.body)) : undefined;
      if (url.endsWith("/api/admin/settings/model-listing")) {
        if (method === "PUT") {
          calls.push({ method, url, body });
          listing = body.mode;
          return json(null, 204);
        }
        return json({ mode: listing });
      }
      if (url.endsWith("/api/admin/models/remove") || url.endsWith("/api/admin/models/restore")) {
        calls.push({ method, url, body });
        const ids = new Set((body.models as { model_id: string }[]).map((m) => m.model_id));
        const removing = url.endsWith("/remove");
        rows = rows.map((m) => (ids.has(m.upstream_id) ? { ...m, removed: removing, listed: false } : m));
        return json(removing ? { removed: ids.size } : { restored: ids.size });
      }
      if (url.includes("/api/admin/models")) return json(rows);
      if (url.includes("/api/admin/providers")) return json(PROVIDERS);
      if (url.includes("/api/admin/accounts")) return json(ACCOUNTS);
      if (url.includes("/api/admin/usage"))
        return json({ totals: {}, daily: [], by_provider: [], by_model: [] });
      return json([]);
    });
    return calls;
  }

  it("removes the checked models after one confirmation that names the count", async () => {
    const calls = stubCatalog([row("alpha"), row("beta"), row("gamma")]);
    renderModels();
    const catalog = await screen.findByRole("region", { name: "Model catalog" });
    fireEvent.click(within(catalog).getByRole("checkbox", { name: "Select prov-a/alpha" }));
    fireEvent.click(within(catalog).getByRole("checkbox", { name: "Select prov-a/beta" }));
    expect(within(catalog).getByText("2 selected")).toBeTruthy();

    fireEvent.click(within(catalog).getByRole("button", { name: "Remove selected" }));
    let dialog = await screen.findByRole("dialog", { name: "Remove 2 models?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(calls).toHaveLength(0);

    fireEvent.click(within(catalog).getByRole("button", { name: "Remove selected" }));
    dialog = await screen.findByRole("dialog", { name: "Remove 2 models?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove 2 models" }));
    await waitFor(() =>
      expect(calls).toEqual([
        {
          method: "POST",
          url: "/api/admin/models/remove",
          body: {
            models: [
              { provider: "prov-a", model_id: "alpha" },
              { provider: "prov-a", model_id: "beta" },
            ],
          },
        },
      ]),
    );
    await waitFor(() => expect(within(catalog).queryByText("alpha")).toBeNull());
    expect(within(catalog).queryByText("beta")).toBeNull();
    expect(within(catalog).getByText("gamma")).toBeTruthy();
    expect(within(catalog).queryByText("2 selected")).toBeNull();
    expect(screen.getByText("Removed 2 models. Restore them from the Removed filter.")).toBeTruthy();
  });

  it("selects every model in the current filter, not only the visible page", async () => {
    stubCatalog(Array.from({ length: 12 }, (_, i) => row(`m-${String(i).padStart(2, "0")}`)));
    renderModels();
    const catalog = await screen.findByRole("region", { name: "Model catalog" });
    fireEvent.click(within(catalog).getByRole("checkbox", { name: "Select all 12 models in this view" }));
    expect(within(catalog).getByText("12 selected")).toBeTruthy();
    fireEvent.click(within(catalog).getByRole("button", { name: "Clear selection" }));
    expect(within(catalog).queryByText("12 selected")).toBeNull();
  });

  it("restores the checked models from the Removed filter", async () => {
    const calls = stubCatalog([
      row("alpha"),
      row("old-a", { removed: true }),
      row("old-b", { removed: true }),
    ]);
    renderModels();
    await screen.findByRole("region", { name: "Model catalog" });
    fireEvent.change(screen.getByLabelText("Model state"), { target: { value: "removed" } });
    const catalog = await screen.findByRole("region", { name: "Model catalog" });
    fireEvent.click(within(catalog).getByRole("checkbox", { name: "Select all 2 models in this view" }));
    expect(within(catalog).queryByRole("button", { name: "Remove selected" })).toBeNull();
    fireEvent.click(within(catalog).getByRole("button", { name: "Restore selected" }));
    await waitFor(() =>
      expect(calls).toEqual([
        {
          method: "POST",
          url: "/api/admin/models/restore",
          body: {
            models: [
              { provider: "prov-a", model_id: "old-a" },
              { provider: "prov-a", model_id: "old-b" },
            ],
          },
        },
      ]),
    );
    expect(
      await screen.findByText("Restored 2 models. They are listed again once their health check passes."),
    ).toBeTruthy();
  });

  it("sorts the whole filtered list, not just the current page", async () => {
    const rows = Array.from({ length: 13 }, (_, i) =>
      row(`m-${String(i).padStart(2, "0")}`, {
        display: i === 12 ? "AAA Name" : `Model ${String(i).padStart(2, "0")}`,
        status: i === 10 ? "ok" : "limited",
      }),
    );
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      const json = (data: unknown) =>
        new Response(JSON.stringify(data), { status: 200, headers: { "content-type": "application/json" } });
      if (url.endsWith("/api/admin/models")) return json(rows);
      if (url.includes("/api/admin/bench")) {
        return json([
          {
            id: "run-best",
            model: "m-11",
            provider: "prov-a",
            started_ms: 1_700_000_000_000,
            score_total: 99,
            scores: {},
            ttft_ms: null,
            tokens_per_s: 0,
            tokens_used: 0,
          },
        ]);
      }
      if (url.includes("/api/admin/usage")) {
        return json({
          totals: {},
          daily: [],
          by_provider: [],
          by_model: [
            {
              model: "prov-a/m-10",
              provider: "prov-a",
              requests: 5,
              tokens: 50,
              success_rate: 1,
              ttft_p50_ms: 50,
            },
            {
              model: "prov-a/m-11",
              provider: "prov-a",
              requests: 5,
              tokens: 50,
              success_rate: 1,
              ttft_p50_ms: 900,
            },
          ],
        });
      }
      if (url.includes("/api/admin/providers")) return json(PROVIDERS);
      if (url.includes("/api/admin/accounts")) return json(ACCOUNTS);
      return json([]);
    });

    renderModels();
    const catalog = await screen.findByRole("region", { name: "Model catalog" });
    const firstRow = () => (within(catalog).getAllByRole("listitem")[0] as HTMLElement).textContent ?? "";
    expect(firstRow()).toContain("Model 00");
    // The best rows live on page 2, so sorting only the visible page would miss them.
    expect(within(catalog).queryByText("AAA Name")).toBeNull();

    const sort = screen.getByLabelText("Sort models");
    fireEvent.change(sort, { target: { value: "name" } });
    await waitFor(() => expect(firstRow()).toContain("AAA Name"));

    fireEvent.change(sort, { target: { value: "bench" } });
    await waitFor(() => expect(firstRow()).toContain("Model 11"));

    fireEvent.change(sort, { target: { value: "ttft" } });
    await waitFor(() => expect(firstRow()).toContain("Model 10"));

    fireEvent.change(sort, { target: { value: "status" } });
    await waitFor(() => expect(firstRow()).toContain("Model 10"));

    fireEvent.change(sort, { target: { value: "" } });
    await waitFor(() => expect(firstRow()).toContain("Model 00"));
  });

  it("marks stable models, filters by them and switches what clients see", async () => {
    const calls = stubCatalog([row("steady", { stable: true }), row("shaky")]);
    renderModels();
    const catalog = await screen.findByRole("region", { name: "Model catalog" });
    const steady = within(catalog).getByText("steady").closest("li") as HTMLElement;
    const shaky = within(catalog).getByText("shaky").closest("li") as HTMLElement;
    expect(within(steady).getByText("STABLE")).toBeTruthy();
    expect(within(shaky).queryByText("STABLE")).toBeNull();

    fireEvent.change(screen.getByLabelText("Model state"), { target: { value: "stable" } });
    await waitFor(() => expect(within(catalog).queryByText("shaky")).toBeNull());
    expect(within(catalog).getByText("steady")).toBeTruthy();

    const clients = screen.getByRole("tablist", { name: "Models clients see" });
    await waitFor(() =>
      expect(within(clients).getByRole("tab", { name: "Stable only" }).getAttribute("aria-selected")).toBe(
        "true",
      ),
    );
    fireEvent.click(within(clients).getByRole("tab", { name: "All working" }));
    await waitFor(() =>
      expect(calls).toEqual([
        { method: "PUT", url: "/api/admin/settings/model-listing", body: { mode: "all" } },
      ]),
    );
    await waitFor(() =>
      expect(within(clients).getByRole("tab", { name: "All working" }).getAttribute("aria-selected")).toBe(
        "true",
      ),
    );
  });
});

describe("ModelsPage prompt discard guard", () => {
  it("asks before switching prompt scope", async () => {
    stubApi();
    renderModels();
    await screen.findByRole("region", { name: "Model catalog" });
    const inspector = screen.getByRole("region", { name: /^Inspect / });
    fireEvent.click(within(inspector).getByRole("tab", { name: "Prompt" }));
    const textarea = (await within(inspector).findByPlaceholderText(
      /You are a coding assistant/,
    )) as HTMLTextAreaElement;
    fireEvent.change(textarea, { target: { value: "Draft prompt" } });

    const scope = within(inspector).getByLabelText("Applies to") as HTMLSelectElement;
    fireEvent.change(scope, { target: { value: "provider" } });
    let confirm = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(confirm).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Discard changes?" })).toBeNull());
    expect(scope.value).toBe("model");
    expect(textarea.value).toBe("Draft prompt");

    fireEvent.change(scope, { target: { value: "provider" } });
    confirm = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(confirm).getByRole("button", { name: "Discard" }));
    await waitFor(() =>
      expect((within(inspector).getByLabelText("Applies to") as HTMLSelectElement).value).toBe("provider"),
    );
  });

  it("asks before switching inspector tab, model or closing with prompt edits", async () => {
    stubApi();
    renderModels();
    const catalog = await screen.findByRole("region", { name: "Model catalog" });
    const inspector = screen.getByRole("region", { name: /^Inspect / });
    fireEvent.click(within(inspector).getByRole("tab", { name: "Prompt" }));
    let textarea = await within(inspector).findByPlaceholderText(/You are a coding assistant/);
    fireEvent.change(textarea, { target: { value: "Draft" } });

    fireEvent.click(within(inspector).getByRole("tab", { name: "Test" }));
    let confirm = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(confirm).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Discard changes?" })).toBeNull());
    expect(within(inspector).getByRole("tab", { name: "Prompt" }).getAttribute("aria-selected")).toBe("true");

    fireEvent.click(within(inspector).getByRole("tab", { name: "Test" }));
    confirm = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(confirm).getByRole("button", { name: "Discard" }));
    expect(await within(inspector).findByRole("button", { name: /^Run$/ })).toBeTruthy();

    fireEvent.click(within(inspector).getByRole("tab", { name: "Prompt" }));
    textarea = await within(inspector).findByPlaceholderText(/You are a coding assistant/);
    fireEvent.change(textarea, { target: { value: "Draft again" } });
    fireEvent.click(within(catalog).getByText("Provider 1 Model Two"));
    confirm = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(confirm).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Discard changes?" })).toBeNull());
    expect(screen.getByRole("region", { name: "Inspect prov-a/model-1" })).toBeTruthy();

    fireEvent.click(within(catalog).getByText("Provider 1 Model Two"));
    confirm = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(confirm).getByRole("button", { name: "Discard" }));
    const nextInspector = await screen.findByRole("region", { name: "Inspect prov-a/model-2" });

    textarea = await within(nextInspector).findByPlaceholderText(/You are a coding assistant/);
    fireEvent.change(textarea, { target: { value: "Close me" } });
    fireEvent.click(within(nextInspector).getByRole("button", { name: "Close inspector" }));
    confirm = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(confirm).getByRole("button", { name: "Discard" }));
    await waitFor(() => expect(screen.queryByRole("region", { name: /^Inspect / })).toBeNull());
  });

  it("asks before leaving the route with a dirty prompt, keeps it on Cancel, and leaves on Discard", async () => {
    stubApi();
    const { router } = renderModels();
    await screen.findByRole("region", { name: "Model catalog" });
    const inspector = screen.getByRole("region", { name: /^Inspect / });
    fireEvent.click(within(inspector).getByRole("tab", { name: "Prompt" }));
    const textarea = (await within(inspector).findByPlaceholderText(
      /You are a coding assistant/,
    )) as HTMLTextAreaElement;
    fireEvent.change(textarea, { target: { value: "Unsaved route draft" } });

    fireEvent.click(screen.getByRole("link", { name: "API keys" }));
    let confirm = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(confirm).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Discard changes?" })).toBeNull());
    expect(router.state.location.pathname).toBe("/models");
    expect(textarea.value).toBe("Unsaved route draft");

    fireEvent.click(screen.getByRole("link", { name: "API keys" }));
    confirm = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(confirm).getByRole("button", { name: "Discard" }));
    await screen.findByText("API keys page");
    await waitFor(() => expect(router.state.location.pathname).toBe("/keys"));
  });

  it("leaves the route at once when the prompt form is clean", async () => {
    stubApi();
    const { router } = renderModels();
    await screen.findByRole("region", { name: "Model catalog" });
    const inspector = screen.getByRole("region", { name: /^Inspect / });
    fireEvent.click(within(inspector).getByRole("tab", { name: "Prompt" }));
    await within(inspector).findByPlaceholderText(/You are a coding assistant/);
    fireEvent.click(screen.getByRole("link", { name: "API keys" }));
    await screen.findByText("API keys page");
    expect(screen.queryByRole("dialog", { name: "Discard changes?" })).toBeNull();
    expect(router.state.location.pathname).toBe("/keys");
  });

  it("lets a redirect to /login through while the prompt form is dirty", async () => {
    stubApi();
    const { router } = renderModels();
    await screen.findByRole("region", { name: "Model catalog" });
    const inspector = screen.getByRole("region", { name: /^Inspect / });
    fireEvent.click(within(inspector).getByRole("tab", { name: "Prompt" }));
    const textarea = await within(inspector).findByPlaceholderText(/You are a coding assistant/);
    fireEvent.change(textarea, { target: { value: "Dirty before 401" } });
    void router.navigate({ to: "/login" });
    await screen.findByText("Login page");
    expect(screen.queryByRole("dialog", { name: "Discard changes?" })).toBeNull();
  });
});
