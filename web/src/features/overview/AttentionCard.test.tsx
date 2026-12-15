import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Attention } from "../../lib/api";
import { AttentionCard } from "./AttentionCard";

vi.mock("@tanstack/react-router", () => ({
  Link: ({ children, to, ...rest }: { children: ReactNode; to: string; [k: string]: unknown }) => (
    <a href={to} {...rest}>
      {children}
    </a>
  ),
}));

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const FIVE: Attention[] = [
  {
    kind: "account_expired",
    provider: "gemini",
    account_id: "acc-1",
    account_name: "main",
    message: "main needs a new sign-in",
    ts_ms: 5,
  },
  {
    kind: "quota_low",
    provider: "gemini",
    account_id: "acc-2",
    account_name: "alt-1",
    message: "alt-1 is low on quota",
    ts_ms: 4,
  },
  {
    kind: "quota_low",
    provider: "gemini",
    account_id: "acc-3",
    account_name: "alt-2",
    message: "alt-2 is low on quota",
    ts_ms: 3,
  },
  {
    kind: "provider_down",
    provider: "openai",
    message: "OpenAI is down",
    ts_ms: 2,
  },
  {
    kind: "backup_failed",
    provider: "gemini",
    message: "Last backup failed",
    ts_ms: 1,
  },
];

function renderCard(attention: Attention[]) {
  vi.stubGlobal(
    "fetch",
    vi.fn(
      async () =>
        new Response(JSON.stringify([]), {
          status: 200,
          headers: { "content-type": "application/json" },
        }),
    ),
  );
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <AttentionCard attention={attention} />
    </QueryClientProvider>,
  );
}

describe("AttentionCard", () => {
  it("keeps every attention item reachable when more than four exist", () => {
    renderCard(FIVE);
    expect(screen.getAllByRole("listitem")).toHaveLength(4);
    expect(screen.queryByText("Last backup failed")).toBeNull();

    const toggle = screen.getByRole("button", { name: "Show all 5" });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(toggle);
    expect(screen.getAllByRole("listitem")).toHaveLength(5);
    expect(screen.getByText("Last backup failed")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Show fewer" }).getAttribute("aria-expanded")).toBe("true");
  });

  it("does not show the toggle at four items or fewer", () => {
    renderCard(FIVE.slice(0, 4));
    expect(screen.getAllByRole("listitem")).toHaveLength(4);
    expect(screen.queryByRole("button", { name: /Show all/ })).toBeNull();
  });
});
