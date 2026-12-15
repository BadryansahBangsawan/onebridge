import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Model } from "../../lib/api";
import type { ComboV3 } from "./api";
import { ComboEditorForm } from "./ComboEditor";

const MODELS: Model[] = [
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
];

const FAST: ComboV3 = {
  name: "fast",
  mode: "fallback",
  stickiness: 0,
  steps: [{ model: "acme/alpha-chat", gone: false }],
  updated_at_ms: 1,
};

function jsonReply(status: number, body: unknown) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function stubFetch(combos: unknown[] = [FAST]) {
  const puts: { url: string; body: unknown }[] = [];
  const fetchMock = vi.fn(async (input: string, init?: RequestInit) => {
    if (input === "/api/admin/combos" && init?.method !== "PUT") {
      return jsonReply(200, combos);
    }
    if (input.startsWith("/api/admin/combos/") && init?.method === "PUT") {
      const body = JSON.parse(String(init.body)) as Record<string, unknown>;
      puts.push({ url: input, body });
      return jsonReply(200, { name: decodeURIComponent(input.split("/").pop() ?? ""), ...body });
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
  });
  vi.stubGlobal("fetch", fetchMock);
  return { fetchMock, puts };
}

function renderEditor(props: Partial<Parameters<typeof ComboEditorForm>[0]> = {}) {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return render(
    <QueryClientProvider client={qc}>
      <ComboEditorForm
        initial={null}
        models={MODELS}
        supportsStepOver={false}
        existingNames={["fast"]}
        onSaved={vi.fn()}
        onCancel={vi.fn()}
        {...props}
      />
    </QueryClientProvider>,
  );
}

function fillNewCombo(name: string) {
  fireEvent.change(screen.getByLabelText("Name"), { target: { value: name } });
  const select = screen.getByLabelText("Add a model from the catalog") as HTMLSelectElement;
  fireEvent.change(select, { target: { value: "acme/beta-flash" } });
  fireEvent.click(screen.getByRole("button", { name: /Add step/i }));
  fireEvent.click(screen.getByRole("button", { name: /Save combo/i }));
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe("ComboEditorForm duplicate names", () => {
  it("refuses a new combo name an existing combo already uses and sends nothing", async () => {
    const { puts } = stubFetch();
    renderEditor();

    fillNewCombo("fast");

    expect(await screen.findByText(/already exists/i)).toBeTruthy();
    expect(puts).toHaveLength(0);
  });

  it("re-reads the combo list before saving so a combo created elsewhere is not overwritten", async () => {
    const { puts } = stubFetch([FAST, { ...FAST, name: "later" }]);
    // The page loaded before "later" existed, so the prop list is stale.
    renderEditor({ existingNames: [] });

    fillNewCombo("later");

    expect(await screen.findByText(/already exists/i)).toBeTruthy();
    await waitFor(() => expect(puts).toHaveLength(0));
  });

  it("shows a Saved notice after saving and clears it on the next edit", async () => {
    const { puts } = stubFetch();
    renderEditor({ initial: FAST, existingNames: ["fast"] });
    expect(screen.queryByText("Combo saved.")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: /Save combo/i }));

    const status = await screen.findByText("Combo saved.");
    expect(status.getAttribute("role")).toBe("status");
    expect(puts).toHaveLength(1);

    fireEvent.click(screen.getByRole("button", { name: "Remove acme/alpha-chat" }));
    expect(screen.queryByText("Combo saved.")).toBeNull();
  });

  it("still saves an existing combo under its own name", async () => {
    const { puts } = stubFetch();
    const onSaved = vi.fn();
    renderEditor({ initial: FAST, existingNames: ["fast"], onSaved });

    fireEvent.click(screen.getByRole("button", { name: /Save combo/i }));

    await waitFor(() => expect(puts).toHaveLength(1));
    expect(puts[0]?.url).toBe("/api/admin/combos/fast");
    expect(onSaved).toHaveBeenCalledWith("fast");
  });
});
