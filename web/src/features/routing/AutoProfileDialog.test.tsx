import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { AutoProfile, Model } from "../../lib/api";
import { AutoProfileDialog } from "./AutoProfileDialog";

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

const PROFILE: AutoProfile = {
  name: "auto/coding",
  required: { tools: true, vision: false, reasoning: true, min_context: 128_000 },
  allow_providers: [],
  deny_providers: [],
  weights: { success: 0.5, ttft: 0.3, bench: 0.2 },
  candidates: [{ model: "commandcode/glm-5.3-flash", score: 0.92 }],
  seed: true,
};

const MODELS: Model[] = [
  {
    id: "commandcode/glm-5.3-flash",
    provider: "commandcode",
    upstream_id: "glm-5.3-flash",
    display: "GLM-5.3 Flash",
    context: 128_000,
    caps: { tools: "yes", vision: "no", reasoning: "yes" },
    status: "ok",
    new: false,
    gone: false,
    last_seen_ms: 1,
  },
  {
    id: "gemini/gemini-4-hydrogen",
    provider: "gemini",
    upstream_id: "gemini-4-hydrogen",
    display: "Gemini 4 Hydrogen",
    context: 256_000,
    caps: { tools: "yes", vision: "yes", reasoning: "yes" },
    status: "ok",
    new: false,
    gone: false,
    last_seen_ms: 1,
  },
];

function jsonReply(body: unknown) {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "content-type": "application/json" },
  });
}

describe("AutoProfileDialog duplicate names", () => {
  function stubAutoFetch(existingOnServer: AutoProfile[]) {
    const puts: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string, init?: RequestInit) => {
        if (input === "/api/admin/models") return jsonReply(MODELS);
        if (input === "/api/admin/auto-profiles") return jsonReply(existingOnServer);
        if (input.includes("/api/admin/auto-profiles/") && init?.method === "PUT") {
          puts.push(input);
          return jsonReply({ ...PROFILE, ...JSON.parse(String(init.body)) });
        }
        if (input.startsWith("/api/admin/usage")) {
          return jsonReply({ totals: {}, daily: [], by_provider: [], by_model: [] });
        }
        return jsonReply([]);
      }),
    );
    return puts;
  }

  function renderNew(existing: AutoProfile[]) {
    const onClose = vi.fn();
    const qc = new QueryClient({
      defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
    });
    render(
      <QueryClientProvider client={qc}>
        <AutoProfileDialog open profile={null} existing={existing} onClose={onClose} />
      </QueryClientProvider>,
    );
    return onClose;
  }

  it("refuses a name that matches an existing auto profile with or without the auto/ prefix", async () => {
    const puts = stubAutoFetch([]);
    renderNew([{ ...PROFILE, name: "auto/audit-auto" }]);

    fireEvent.change(screen.getByLabelText("Profile name"), { target: { value: "audit-auto" } });
    fireEvent.click(screen.getByRole("button", { name: "Save profile" }));

    expect(await screen.findByText("A profile with that name already exists.")).toBeTruthy();
    expect(puts).toHaveLength(0);
  });

  it("re-reads the profiles before saving so one created elsewhere is not overwritten", async () => {
    const puts = stubAutoFetch([{ ...PROFILE, name: "auto/audit-auto" }]);
    renderNew([]);

    fireEvent.change(screen.getByLabelText("Profile name"), { target: { value: "audit-auto" } });
    fireEvent.click(screen.getByRole("button", { name: "Save profile" }));

    expect(await screen.findByText("A profile with that name already exists.")).toBeTruthy();
    expect(puts).toHaveLength(0);
  });
});

describe("AutoProfileDialog discard guard", () => {
  it("asks before closing with unsaved edits and closes after confirming", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string) => {
        if (input === "/api/admin/models") return jsonReply(MODELS);
        if (input.startsWith("/api/admin/usage")) {
          return jsonReply({ totals: {}, daily: [], by_provider: [], by_model: [] });
        }
        return jsonReply([]);
      }),
    );
    const onClose = vi.fn();
    const qc = new QueryClient({
      defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
    });
    render(
      <QueryClientProvider client={qc}>
        <AutoProfileDialog open profile={PROFILE} existing={[PROFILE]} onClose={onClose} />
      </QueryClientProvider>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Vision" }));
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    let confirm = await screen.findByRole("dialog", { name: "Discard changes?" });
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.click(within(confirm).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Discard changes?" })).toBeNull());
    expect(screen.getByText("Edit auto profile")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    confirm = await screen.findByRole("dialog", { name: "Discard changes?" });
    fireEvent.click(within(confirm).getByRole("button", { name: "Discard" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
  });
});

describe("AutoProfileDialog", () => {
  it("toggles capability chips, recomputes live top-3, and submits updated profile", async () => {
    let putBody: Record<string, unknown> | null = null;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string, init?: RequestInit) => {
        if (input === "/api/admin/models") return jsonReply(MODELS);
        if (input.startsWith("/api/admin/usage")) {
          return jsonReply({
            totals: {
              requests: 10,
              tokens_in: 100,
              tokens_out: 100,
              tokens_cached: 0,
              tokens_reasoning: 0,
              error_rate: 0,
            },
            daily: [],
            by_provider: [],
            by_model: [
              {
                model: "gemini/gemini-4-hydrogen",
                provider: "gemini",
                requests: 10,
                tokens: 200,
                success_rate: 0.99,
                ttft_p50_ms: 900,
              },
            ],
          });
        }
        if (input.includes("/api/admin/auto-profiles/") && init?.method === "PUT") {
          putBody = JSON.parse(String(init.body)) as Record<string, unknown>;
          return jsonReply({ ...PROFILE, ...putBody });
        }
        return jsonReply([]);
      }),
    );

    const onClose = vi.fn();
    const qc = new QueryClient({
      defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
    });
    render(
      <QueryClientProvider client={qc}>
        <AutoProfileDialog open profile={PROFILE} existing={[PROFILE]} onClose={onClose} />
      </QueryClientProvider>,
    );

    expect(screen.getByText("Edit auto profile")).toBeTruthy();
    expect(screen.getByText("glm-5.3-flash")).toBeTruthy();

    // Toggling Vision narrows live top-3 to Gemini 4 Hydrogen
    fireEvent.click(screen.getByRole("button", { name: "Vision" }));
    await waitFor(() => expect(screen.getByText("Gemini 4 Hydrogen")).toBeTruthy());
    expect(screen.queryByText("GLM-5.3 Flash")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Save profile" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(putBody).toMatchObject({
      name: "auto/coding",
      required: { tools: true, vision: true, reasoning: true, min_context: 128_000 },
    });
  });
});
