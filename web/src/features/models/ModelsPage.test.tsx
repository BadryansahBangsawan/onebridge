import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { BenchRun, Model, Provider } from "../../lib/api";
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

const MODELS: Model[] = [
  ...PROVIDERS.map((p) => ({
    id: `${p.id}/model-1`,
    provider: p.id,
    upstream_id: "model-1",
    display: `${p.display} Model`,
    context: 128_000,
    caps: { tools: "yes" as const, vision: "unknown" as const, reasoning: "unknown" as const },
    status: "ok" as const,
    new: false,
    gone: false,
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

function stubApi(overrides: Record<string, () => Response> = {}) {
  return vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const url = String(input);
    for (const [pattern, fn] of Object.entries(overrides)) {
      if (url.includes(pattern)) return fn();
    }
    const json = (data: unknown) =>
      new Response(JSON.stringify(data), { status: 200, headers: { "content-type": "application/json" } });
    if (url.includes("/api/admin/models/test"))
      return json({ ok: true, model: "prov-a/model-1", latency_ms: 50 });
    if (url.includes("/api/admin/models")) return json(MODELS);
    if (url.includes("/api/admin/providers")) return json(PROVIDERS);
    if (url.includes("/api/admin/bench")) return json(BENCH_RUNS);
    if (url.includes("/api/admin/auto-profiles")) return json([]);
    if (url.includes("/api/admin/combos")) return json([]);
    if (url.includes("/api/admin/system-prompts")) return json([]);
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

function renderModels() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <ShellContext.Provider
        value={{
          caps: {
            browser_login: true,
            version: "0.1.4",
            auth: "loopback",
            api_base: "http://127.0.0.1:20194/v1",
          },
          stream: "live",
          openDrawer: () => {},
          openCommand: () => {},
        }}
      >
        <ModelsPage />
      </ShellContext.Provider>
    </QueryClientProvider>,
  );
}

describe("ModelsPage", () => {
  it("renders all provider tabs using display names, shows bench score, and mounts only one inspector on desktop", async () => {
    stubApi();
    renderModels();

    expect((await screen.findAllByText("Provider 5")).length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByRole("region", { name: /^Inspect / })).toHaveLength(1);
    expect(screen.getAllByText("88").length).toBeGreaterThanOrEqual(1);
  });

  it("isolates draft system prompt text and test errors per model", async () => {
    stubApi({
      "/api/admin/models/test": () =>
        new Response(JSON.stringify({ error: { code: "upstream_failed", message: "Model 1 failed" } }), {
          status: 502,
          headers: { "content-type": "application/json" },
        }),
    });
    renderModels();

    const catalog = await screen.findByRole("region", { name: "Model catalog" });
    await within(catalog).findByText("Provider 1 Model");

    // Trigger a test failure on model-1
    fireEvent.click(screen.getByRole("button", { name: /^Run$/ }));
    expect(await screen.findByText(/Model 1 failed/)).toBeTruthy();

    // Switch to model-2: model-1's test error must not leak
    fireEvent.click(within(catalog).getByText("Provider 1 Model Two"));
    await waitFor(() => {
      expect(screen.queryByText(/Model 1 failed/)).toBeNull();
    });

    // Switch to System prompt tab, type draft on model-2, then switch back to model-1
    fireEvent.click(screen.getByRole("tab", { name: "System prompt" }));
    const textarea = (await screen.findByPlaceholderText(
      /You are a coding assistant/,
    )) as HTMLTextAreaElement;
    fireEvent.change(textarea, { target: { value: "Prompt for model 2" } });
    expect(textarea.value).toBe("Prompt for model 2");

    fireEvent.click(within(catalog).getByText("Provider 1 Model"));
    const nextTextarea = (await screen.findByPlaceholderText(
      /You are a coding assistant/,
    )) as HTMLTextAreaElement;
    expect(nextTextarea.value).toBe("");
  });

  it("opens the New combo dialog from the header CTA and avoids duplicate primary CTA on Auto tab", async () => {
    stubApi();
    renderModels();
    await screen.findByRole("region", { name: "Model catalog" });

    // Clicking header New combo switches to Combos and opens dialog
    fireEvent.click(screen.getAllByRole("button", { name: "New combo" })[0] as HTMLElement);
    expect(await screen.findByRole("heading", { name: "New combo" })).toBeTruthy();

    // Switching to Auto tab hides the header New combo CTA so only Auto's New profile is primary
    fireEvent.click(screen.getAllByRole("tab", { name: /^Auto/ })[0] as HTMLElement);
    expect((await screen.findAllByRole("button", { name: "New profile" })).length).toBeGreaterThanOrEqual(1);
    expect(screen.queryByRole("button", { name: "New combo" })).toBeNull();
  });

  it("handles null ttft_ms in inspector Bench tab and offers a Run bench button", async () => {
    stubApi();
    renderModels();
    await screen.findByRole("region", { name: "Model catalog" });

    const inspector = screen.getByRole("region", { name: /^Inspect / });
    fireEvent.click(within(inspector).getByRole("tab", { name: "Bench" }));
    expect(await within(inspector).findByRole("button", { name: /Run bench/i })).toBeTruthy();
  });
});
