import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { act } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ApiKey, Provider, UsageReport } from "../../lib/api";
import { ShellContext } from "../shell/ShellContext";
import type { V3UsageReport } from "./api";
import { UsagePage } from "./UsagePage";

const USAGE_LEGACY: UsageReport = {
  totals: {
    requests: 5,
    tokens_in: 480,
    tokens_out: 180,
    tokens_cached: 160,
    tokens_reasoning: 0,
    error_rate: 0.2,
    ttft_p50_ms: 27,
  },
  daily: [
    {
      day: "2026-12-06",
      requests: 2,
      tokens_in: 240,
      tokens_out: 90,
      tokens_cached: 80,
      tokens_reasoning: 0,
    },
    {
      day: "2026-12-07",
      requests: 3,
      tokens_in: 240,
      tokens_out: 90,
      tokens_cached: 80,
      tokens_reasoning: 0,
    },
  ],
  by_provider: [{ provider: "fake-openai", requests: 5, tokens: 660 }],
  by_model: [
    {
      model: "fake-openai/gpt-4o-mini",
      provider: "fake-openai",
      requests: 4,
      tokens: 660,
      success_rate: 1,
      ttft_p50_ms: 29,
      tokens_per_s: 1666.7,
    },
    {
      model: "fake-openai/fail-model",
      provider: "fake-openai",
      requests: 1,
      tokens: 0,
      success_rate: 0,
      ttft_p50_ms: null,
      tokens_per_s: 0,
    },
  ],
};

const USAGE_V3: V3UsageReport = {
  ...USAGE_LEGACY,
  previous: {
    requests: 4,
    tokens: 500,
    success_rate: 0.85,
    ttft_p50_ms: 87,
  },
  daily_by_provider: [
    { day: "2026-12-06", provider: "fake-openai", tokens: 330 },
    { day: "2026-12-07", provider: "fake-openai", tokens: 330 },
  ],
  performance: {
    by_model: [
      {
        provider: "fake-openai",
        model: "fake-openai/gpt-4o-mini",
        requests: 4,
        success_rate: 1,
        ttft_p50_ms: 29,
        tok_s: 88.4,
      },
    ],
    by_key: [
      {
        key_id: "k1",
        key_name: "omp-mac",
        requests: 5,
        tokens: 660,
        success_rate: 0.98,
        ttft_p50_ms: 30,
        tok_s: 92,
      },
    ],
  },
  detail_days: 14,
};

const PROVIDERS: Provider[] = [
  {
    id: "fake-openai",
    kind: "openai-compat",
    display: "Fake OpenAI",
    enabled: true,
    health: "healthy",
    accounts_ready: 0,
    accounts_total: 0,
    models: 2,
    endpoint: "/p/fake-openai/v1",
    strategy: "rotate",
    gates: { rpm: 60, concurrency: 4, queue_wait_ms: 30_000, min_interval_ms: 0 },
    settings: {},
    removable: true,
  },
];

const KEYS: ApiKey[] = [
  {
    id: "k1",
    name: "omp-mac",
    scopes: [{ kind: "pool" }],
    created_at_ms: 1_700_000_000_000,
    last_used_at_ms: 1_700_000_100_000,
    revoked_at_ms: null,
  },
];

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function renderUsage() {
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
        <UsagePage />
      </ShellContext.Provider>
    </QueryClientProvider>,
  );
}

describe("UsagePage", () => {
  it("falls back cleanly on older servers without previous/daily_by_provider/performance and excludes cached tokens", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      const body = url.includes("/api/admin/providers")
        ? PROVIDERS
        : url.includes("/api/admin/keys")
          ? KEYS
          : USAGE_LEGACY;
      return new Response(JSON.stringify(body), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });

    renderUsage();

    expect(await screen.findByText("Success rate")).toBeTruthy();
    expect(await screen.findAllByText("Fake OpenAI")).toBeTruthy();

    // Total tokens = 480 + 180 + 0 = 660 (must NOT double-count 160 cached -> 820)
    expect(screen.queryByText("820")).toBeNull();
    expect(screen.getByText(/660 tokens · 30 days/)).toBeTruthy();

    // No fake deltas when `previous` is absent
    expect(screen.queryByText("-20%")).toBeNull();

    // Falls back to stacked token types chart & hides By key tab when performance.by_key is absent
    expect(screen.getByText(/Stacked token types/)).toBeTruthy();
    expect(screen.queryByRole("tab", { name: "By key" })).toBeNull();

    // tok/s rounded to integer and 0% success colored bad
    expect(screen.getByText("1667")).toBeTruthy();
    const zeroCell = screen.getByText("0%");
    expect(zeroCell.className).toContain("text-bad");
  });

  it("renders v3 7d/30d/90d, API key filter, previous deltas, daily_by_provider chart, and Per model / By key table", async () => {
    const usageUrls: string[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      if (url.includes("/api/admin/usage")) usageUrls.push(url);
      const body = url.includes("/api/admin/providers")
        ? PROVIDERS
        : url.includes("/api/admin/keys")
          ? KEYS
          : USAGE_V3;
      return new Response(JSON.stringify(body), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });

    renderUsage();

    // Period deltas from `previous` (tokens +32%, requests +25%, success -5%, ttft -60ms)
    expect(await screen.findByText("+32%")).toBeTruthy();
    expect(screen.getByText("+25%")).toBeTruthy();
    expect(screen.getByText("-5%")).toBeTruthy();
    expect(screen.getByText("-60ms")).toBeTruthy();

    // Stacked by provider chart renders when daily_by_provider is provided
    expect(screen.getByText(/Stacked by provider/)).toBeTruthy();

    // Switch Performance to By key
    const perfTabs = screen.getByRole("tablist", { name: "Performance breakdown" });
    fireEvent.click(within(perfTabs).getByRole("tab", { name: "By key" }));
    expect(await screen.findByText("92")).toBeTruthy();

    // Switch range to 90d and filter by API key
    const rangeTabs = screen.getByRole("tablist", { name: "Usage timeframe" });
    fireEvent.click(within(rangeTabs).getByRole("tab", { name: "90d" }));
    const keySelect = screen.getByLabelText("Filter by API key") as HTMLSelectElement;
    await waitFor(() => expect(keySelect.options.length).toBeGreaterThan(1));
    fireEvent.change(keySelect, { target: { value: "k1" } });

    await waitFor(() => {
      expect(usageUrls.some((u) => u.includes("days=90") && u.includes("key=k1"))).toBe(true);
    });
  });

  it("draws only providers with a share in the provider bar, largest first", async () => {
    const usage: UsageReport = {
      ...USAGE_LEGACY,
      by_provider: [
        { provider: "bb", requests: 1, tokens: 40 },
        { provider: "commandcode", requests: 3, tokens: 0 },
        { provider: "freepi", requests: 9, tokens: 9_000 },
      ],
    };
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      const body = url.includes("/api/admin/providers")
        ? PROVIDERS
        : url.includes("/api/admin/keys")
          ? KEYS
          : usage;
      return new Response(JSON.stringify(body), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });

    renderUsage();

    const bar = await screen.findByRole("img", { name: "Provider share" });
    const segments = [...bar.children].map((segment) => segment.getAttribute("title") ?? "");
    expect(segments).toEqual(["FreePi: 100%", "bb: <1%"]);
    // The list keeps every provider, in the same order, and a small share is not shown as 0%.
    const share = screen.getByRole("list", { name: "Provider share by provider" });
    const rows = within(share)
      .getAllByRole("listitem")
      .map((row) => row.textContent ?? "");
    expect(rows[0]).toMatch(/FreePi9K100%$/);
    expect(rows[1]).toMatch(/bb40<1%$/);
    expect(rows[2]).toMatch(/Command Code00%$/);
  });

  it("labels requests that never reached a provider with their request count", async () => {
    const usage: UsageReport = {
      ...USAGE_LEGACY,
      by_provider: [
        { provider: "freepi", requests: 60, tokens: 5_000 },
        { provider: "", requests: 30, tokens: 0 },
      ],
    };
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      const body = url.includes("/api/admin/providers")
        ? PROVIDERS
        : url.includes("/api/admin/keys")
          ? KEYS
          : usage;
      return new Response(JSON.stringify(body), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });

    renderUsage();

    const share = await screen.findByRole("list", { name: "Provider share by provider" });
    const rows = within(share)
      .getAllByRole("listitem")
      .map((row) => row.textContent ?? "");
    expect(rows[1]).toMatch(/No provider30 req$/);
    expect(rows[1]).not.toContain("%");
  });

  it("moves the focus between chart days, with one tab stop per chart", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      const body = url.includes("/api/admin/providers")
        ? PROVIDERS
        : url.includes("/api/admin/keys")
          ? KEYS
          : USAGE_V3;
      return new Response(JSON.stringify(body), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });

    renderUsage();

    // Daily tokens: one Tab stop; an arrow key moves the focus to the new day and shows its text.
    const bars = await screen.findByRole("group", { name: "Daily tokens stacked by provider" });
    const barButtons = within(bars).getAllByRole("button");
    const barAt = (index: number): HTMLElement => {
      const el = barButtons[index];
      if (!el) throw new Error("the daily chart renders no day bar");
      return el;
    };
    const trend = bars.closest("section") as HTMLElement;
    expect(barAt(0).getAttribute("tabindex")).toBe("0");
    expect(barAt(1).getAttribute("tabindex")).toBe("-1");
    await act(async () => barAt(0).focus());
    expect(document.activeElement).toBe(barAt(0));
    expect(within(trend).getByText(barAt(0).title, { selector: "p" })).toBeTruthy();

    fireEvent.keyDown(barAt(0), { key: "ArrowRight" });
    expect(document.activeElement).toBe(barAt(1));
    expect(barAt(1).getAttribute("tabindex")).toBe("0");
    expect(barAt(0).getAttribute("tabindex")).toBe("-1");
    expect(within(trend).getByText(barAt(1).title, { selector: "p" })).toBeTruthy();
    // The focused button names the day; the caption is a visual echo, not a second announcement.
    expect(within(trend).getByText(barAt(1).title, { selector: "p" }).getAttribute("aria-live")).toBeNull();

    fireEvent.keyDown(barAt(1), { key: "End" });
    expect(document.activeElement).toBe(barButtons.at(-1));
    fireEvent.keyDown(barAt(barButtons.length - 1), { key: "Home" });
    expect(document.activeElement).toBe(barAt(0));

    // The caption clears only once the focus leaves the whole chart.
    await act(async () => (document.activeElement as HTMLElement).blur());
    expect(within(trend).queryByText(barAt(0).title, { selector: "p" })).toBeNull();

    // Heatmap: one Tab stop; arrows (and Home/End) move the focus between days.
    const heatmap = screen.getByRole("group", { name: "Tokens per day" });
    const cells = within(heatmap).getAllByRole("button");
    const cellAt = (index: number): HTMLElement => {
      const el = cells[index];
      if (!el) throw new Error("the heatmap renders no day cell");
      return el;
    };
    const heatSection = heatmap.closest("section") as HTMLElement;
    expect(cellAt(0).getAttribute("tabindex")).toBe("0");
    expect(cellAt(1).getAttribute("tabindex")).toBe("-1");
    await act(async () => cellAt(0).focus());
    expect(document.activeElement).toBe(cellAt(0));
    expect(within(heatSection).getByText(cellAt(0).title, { selector: "p" })).toBeTruthy();

    fireEvent.keyDown(cellAt(0), { key: "ArrowRight" });
    expect(document.activeElement).toBe(cellAt(1));
    expect(cellAt(1).getAttribute("tabindex")).toBe("0");
    expect(cellAt(0).getAttribute("tabindex")).toBe("-1");
    fireEvent.keyDown(cellAt(1), { key: "ArrowDown" });
    expect(document.activeElement).toBe(cells[8]);
    fireEvent.keyDown(cellAt(8), { key: "End" });
    expect(document.activeElement).toBe(cells.at(-1));
    fireEvent.keyDown(cellAt(cells.length - 1), { key: "Home" });
    expect(document.activeElement).toBe(cellAt(0));
    expect(
      within(heatSection).getByText(cellAt(0).title, { selector: "p" }).getAttribute("aria-live"),
    ).toBeNull();

    await act(async () => (document.activeElement as HTMLElement).blur());
    expect(within(heatSection).queryByText(cellAt(0).title, { selector: "p" })).toBeNull();
  });
});
