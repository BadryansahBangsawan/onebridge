import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Provider, UsageReport } from "../../lib/api";
import { ShellContext } from "../shell/ShellContext";
import { UsagePage } from "./UsagePage";

const USAGE: UsageReport = {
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
            version: "0.1.4",
            auth: "loopback",
            api_base: "http://127.0.0.1:20194/v1",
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
  it("excludes cached tokens from totals, shows Success rate without a fake delta, and formats provider display + model metrics", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      const body = url.includes("/api/admin/providers") ? PROVIDERS : USAGE;
      return new Response(JSON.stringify(body), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });

    renderUsage();

    // Wait for both usage and provider display names
    expect(await screen.findByText("Success rate")).toBeTruthy();
    expect(await screen.findAllByText("Fake OpenAI")).toBeTruthy();

    // Total tokens = 480 + 180 + 0 = 660 (must NOT double-count 160 cached -> 820)
    expect(screen.queryByText("820")).toBeNull();
    expect(screen.getByText(/660 tokens · 30 days/)).toBeTruthy();

    // Success rate card should not show a fake -20% trend badge
    expect(screen.queryByText("-20%")).toBeNull();

    // tok/s rounded to integer and 0% success colored bad
    expect(screen.getByText("1667")).toBeTruthy();
    const zeroCell = screen.getByText("0%");
    expect(zeroCell.className).toContain("text-bad");
  });
});
