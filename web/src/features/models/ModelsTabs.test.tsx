import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { AutoProfile, Model, Provider } from "../../lib/api";
import { AliasesPanel } from "./AliasesPanel";
import { AutoPanel } from "./AutoPanel";
import { CombosPanel } from "./CombosPanel";

const PROVIDERS: Provider[] = [
  {
    id: "fake-openai",
    kind: "openai-compat",
    display: "Fake OpenAI",
    enabled: true,
    health: "healthy",
    accounts_ready: 1,
    accounts_total: 1,
    models: 1,
    endpoint: "/p/fake-openai/v1",
    strategy: "rotate",
    gates: { rpm: 60, concurrency: 4, queue_wait_ms: 30_000, min_interval_ms: 0 },
    settings: {},
    removable: true,
  },
];

const MODELS: Model[] = [
  {
    id: "fake-openai/gpt-4o-mini",
    provider: "fake-openai",
    upstream_id: "gpt-4o-mini",
    display: "GPT-4o mini",
    context: 128_000,
    caps: { tools: "yes", vision: "unknown", reasoning: "unknown" },
    status: "ok",
    new: false,
    gone: false,
    last_seen_ms: 1_700_000_000_000,
  },
];

const AUTO: AutoProfile[] = [
  {
    name: "auto/coding",
    required: { tools: true, vision: false, reasoning: false, min_context: 0 },
    allow_providers: [],
    deny_providers: [],
    weights: { success: 1.0, ttft: 0.2, bench: 1.5 },
    candidates: [{ model: "fake-openai/gpt-4o-mini", score: 2.16 }],
    seed: true,
  },
];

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

function stubFetch() {
  return vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const url = String(input);
    const json = (data: unknown) =>
      new Response(JSON.stringify(data), { status: 200, headers: { "content-type": "application/json" } });
    if (url.includes("/api/admin/auto-profiles")) return json(AUTO);
    if (url.includes("/api/admin/providers")) return json(PROVIDERS);
    if (url.includes("/api/admin/models")) return json(MODELS);
    if (url.includes("/api/admin/settings/bench")) return json({ nightly_budget: {}, hour: "02:00" });
    if (url.includes("/api/admin/aliases")) return json([]);
    if (url.includes("/api/admin/combos")) return json([]);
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

function wrap(ui: React.ReactNode) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(<QueryClientProvider client={qc}>{ui}</QueryClientProvider>);
}

describe("Models sub-tabs", () => {
  it("renders AutoPanel with normalized scores, 'any context' copy, and interpolated dialog subtitle", async () => {
    stubFetch();
    wrap(<AutoPanel />);

    expect(await screen.findByText(/any context/i)).toBeTruthy();
    expect(screen.queryByText(/— context/)).toBeNull();
    // 2.16 / 2.7 = 80.0
    expect(screen.getByText("80")).toBeTruthy();
    // Normalized weights 37% / 7% / 56%
    expect(screen.getByText(/37% \/ 7% \/ 56%/)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Edit auto/coding" }));
    expect(await screen.findByText(/Clients call auto\/coding;/)).toBeTruthy();
  });

  it("offers New profile inside the embedded AutoPanel so phones can create one", async () => {
    stubFetch();
    wrap(<AutoPanel embedded />);

    expect(await screen.findByText("auto/coding")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "New profile" }));
    expect(await screen.findByText("New auto profile")).toBeTruthy();
    expect(document.querySelectorAll("dialog[open]")).toHaveLength(1);
  });

  it("marks aliases whose model or provider target is missing from the catalog", async () => {
    const aliases = [
      { id: "a1", kind: "model", provider: null, from: "gpt-test", to: "acme/alpha-chat", source: "user" },
      {
        id: "a2",
        kind: "model",
        provider: null,
        from: "ok-alias",
        to: "fake-openai/gpt-4o-mini",
        source: "user",
      },
      { id: "a3", kind: "model", provider: null, from: "to-combo", to: "combo:fast", source: "user" },
      { id: "a4", kind: "model", provider: null, from: "to-auto", to: "auto/coding", source: "user" },
      { id: "a5", kind: "prefix", provider: null, from: "old", to: "ghost", source: "user" },
      { id: "a6", kind: "prefix", provider: null, from: "fpi", to: "fake-openai", source: "user" },
    ];
    const combos = [{ name: "fast", mode: "fallback", stickiness: 0, steps: [], updated_at_ms: 1 }];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      const json = (data: unknown) =>
        new Response(JSON.stringify(data), { status: 200, headers: { "content-type": "application/json" } });
      if (url.includes("/api/admin/aliases")) return json(aliases);
      if (url.includes("/api/admin/auto-profiles")) return json(AUTO);
      if (url.includes("/api/admin/providers")) return json(PROVIDERS);
      if (url.includes("/api/admin/models")) return json(MODELS);
      if (url.includes("/api/admin/combos")) return json(combos);
      return json([]);
    });

    wrap(<AliasesPanel />);
    const missing = (await screen.findByText("acme/alpha-chat")).closest("li") as HTMLElement;
    await waitFor(() => expect(within(missing).getByText("GONE")).toBeTruthy());
    const ok = screen.getByText("fake-openai/gpt-4o-mini").closest("li") as HTMLElement;
    expect(within(ok).queryByText("GONE")).toBeNull();
    const toCombo = screen.getByText("combo:fast").closest("li") as HTMLElement;
    expect(within(toCombo).queryByText("GONE")).toBeNull();
    const toAuto = screen.getByText("auto/coding").closest("li") as HTMLElement;
    expect(within(toAuto).queryByText("GONE")).toBeNull();
    const ghost = screen.getByText("ghost").closest("li") as HTMLElement;
    expect(within(ghost).getByText("GONE")).toBeTruthy();
    const providerOk = screen.getByText("fake-openai").closest("li") as HTMLElement;
    expect(within(providerOk).queryByText("GONE")).toBeNull();
  });

  it("refuses an alias that points to itself in the add dialog without posting", async () => {
    const fetchSpy = stubFetch();
    wrap(<AliasesPanel />);
    await screen.findByText(/No aliases yet/i);
    fireEvent.click(screen.getAllByRole("button", { name: /Add alias/i })[0] as HTMLElement);

    const dialog = screen.getByRole("dialog", { name: "Add alias" });
    fireEvent.change(within(dialog).getByLabelText("From"), { target: { value: "acme/alpha-chat" } });
    fireEvent.change(within(dialog).getByLabelText("To"), { target: { value: "acme/alpha-chat" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Add alias" }));

    expect(await within(dialog).findByText(/itself/i)).toBeTruthy();
    const posted = fetchSpy.mock.calls.some(
      ([url, init]) =>
        String(url) === "/api/admin/aliases" && (init as RequestInit | undefined)?.method === "POST",
    );
    expect(posted).toBe(false);
  });

  it("asks before closing the add alias form with edits", async () => {
    stubFetch();
    wrap(<AliasesPanel />);
    await screen.findByText(/No aliases yet/i);
    fireEvent.click(screen.getAllByRole("button", { name: /Add alias/i })[0] as HTMLElement);
    const dialog = screen.getByRole("dialog", { name: "Add alias" });
    fireEvent.change(within(dialog).getByLabelText("From"), { target: { value: "old/model" } });

    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    const confirm = await screen.findByRole("dialog", { name: "Discard changes?" });
    expect(screen.getByRole("dialog", { name: "Add alias" })).toBeTruthy();
    fireEvent.click(within(confirm).getByRole("button", { name: "Discard" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Add alias" })).toBeNull());
  });

  it("gives AddAliasDialog datalist a distinct id from its input", async () => {
    stubFetch();
    const { container } = wrap(<AliasesPanel />);
    await screen.findByText(/No aliases yet/i);
    fireEvent.click(screen.getAllByRole("button", { name: /Add alias/i })[0] as HTMLElement);

    const datalist = container.querySelector("datalist");
    expect(datalist).not.toBeNull();
    const matching = container.querySelectorAll(`#${CSS.escape(datalist?.id ?? "")}`);
    expect(matching).toHaveLength(1);
    const input = container.querySelector(`input[list="${datalist?.id}"]`);
    expect(input).not.toBeNull();
  });

  it("defers ComboDialog name validation until touched and clears model picker after adding a step", async () => {
    stubFetch();
    wrap(<CombosPanel />);
    await screen.findByText(/No combos yet/i);
    fireEvent.click(screen.getAllByRole("button", { name: /New combo/i })[0] as HTMLElement);

    // No immediate error before user interacts
    expect(screen.queryByText("Give the combo a name.")).toBeNull();

    const select = screen.getByLabelText("Add a model from the catalog") as HTMLSelectElement;
    fireEvent.change(select, { target: { value: "fake-openai/gpt-4o-mini" } });
    fireEvent.click(screen.getByRole("button", { name: /Add step/i }));
    expect(select.value).toBe("");
  });
});
