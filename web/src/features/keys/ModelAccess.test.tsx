import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { ApiKey } from "../../lib/api";
import { CreateKeyDialog } from "./CreateKeyDialog";
import { KeysPanel } from "./KeysPanel";

// docs/specs/key-model-access.md §6: the Keys page edits which models a key may call.

const OPEN_KEY: ApiKey = {
  id: "key_omp_3f9a",
  name: "omp-mac",
  scopes: [{ kind: "pool" }],
  allowed_models: [],
  created_at_ms: 1_700_000_000_000,
  last_used_at_ms: null,
  revoked_at_ms: null,
};

const LIMITED_KEY: ApiKey = {
  ...OPEN_KEY,
  id: "key_bot_77aa",
  name: "team-bot",
  allowed_models: ["gemini/*", "!gemini/gemini-4-neon"],
};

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

const json = (data: unknown, status = 200) =>
  new Response(JSON.stringify(data), { status, headers: { "content-type": "application/json" } });

/** Admin API fake: the catalog, one combo, and whatever the test sends to the keys routes. */
function fakeApi(onKeys: (method: string, url: string, body: unknown) => Response | null) {
  return vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = String(input);
    const method = init?.method ?? "GET";
    const body = init?.body ? JSON.parse(String(init.body)) : undefined;
    if (url.includes("/api/admin/keys")) {
      const reply = onKeys(method, url, body);
      if (reply) return reply;
    }
    if (url.includes("/api/admin/models")) {
      return json([
        { id: "gemini/gemini-4-carbon", provider: "gemini", upstream_id: "gemini-4-carbon" },
        { id: "freepi/glm-5.3", provider: "freepi", upstream_id: "glm-5.3" },
        { id: "freepi/gone-model", provider: "freepi", upstream_id: "gone-model", removed: true },
      ]);
    }
    if (url.includes("/api/admin/combos")) return json([{ name: "pair", steps: [] }]);
    // The admin API names auto profiles with their prefix, as clients call them.
    if (url.includes("/api/admin/auto-profiles")) return json([{ name: "auto/fast" }]);
    return json([]);
  });
}

function renderWithClient(ui: React.ReactNode) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(<QueryClientProvider client={qc}>{ui}</QueryClientProvider>);
}

describe("Model access on a new key", () => {
  it("starts open to every model, picks from the catalog, keeps a typed pattern and sends the list", async () => {
    const posted: unknown[] = [];
    fakeApi((method, _url, body) => {
      if (method !== "POST") return null;
      posted.push(body);
      return json({ key: { ...OPEN_KEY, name: "bot" }, token: "ob_test_token" });
    });
    renderWithClient(<CreateKeyDialog open onClose={() => {}} />);
    const dialog = screen.getByRole("dialog", { name: "New API key" });
    fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "bot" } });

    const access = within(dialog).getByRole("group", { name: "Model access" });
    expect(within(access).getByText("Every model is allowed.")).toBeTruthy();

    // The picker offers published models and combos, never a removed model.
    await waitFor(() =>
      expect(access.querySelector('option[value="gemini/gemini-4-carbon"]')).not.toBeNull(),
    );
    expect(access.querySelector('option[value="combo:pair"]')).not.toBeNull();
    expect(access.querySelector('option[value="auto/fast"]')).not.toBeNull();
    expect(access.querySelector('option[value="auto/auto/fast"]')).toBeNull();
    expect(access.querySelector('option[value="freepi/gone-model"]')).toBeNull();

    const input = within(access).getByLabelText("Add a model or pattern");
    fireEvent.change(input, { target: { value: "gemini/gemini-4-carbon" } });
    fireEvent.keyDown(input, { key: "Enter" });
    fireEvent.change(input, { target: { value: "freepi/glm-5.3" } });
    fireEvent.click(within(access).getByRole("button", { name: "Add" }));
    expect(within(access).getByText("Only the models below are allowed.")).toBeTruthy();

    fireEvent.click(within(access).getByRole("button", { name: "Remove freepi/glm-5.3" }));
    expect(within(access).queryByText("freepi/glm-5.3")).toBeNull();

    // A pattern still in the box when the form is sent is kept, not dropped.
    fireEvent.change(input, { target: { value: "combo:*" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Create key" }));
    await waitFor(() => expect(posted).toHaveLength(1));
    expect(posted[0]).toMatchObject({
      name: "bot",
      allowed_models: ["gemini/gemini-4-carbon", "combo:*"],
    });
  });

  it("refuses a duplicate entry next to the field and keeps what was typed", async () => {
    fakeApi(() => null);
    renderWithClient(<CreateKeyDialog open onClose={() => {}} />);
    const access = screen.getByRole("group", { name: "Model access" });
    const input = within(access).getByLabelText("Add a model or pattern") as HTMLInputElement;
    fireEvent.change(input, { target: { value: "gemini/*" } });
    fireEvent.keyDown(input, { key: "Enter" });
    fireEvent.change(input, { target: { value: "GEMINI/*" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(within(access).getByText("Already in the list.")).toBeTruthy();
    expect(input.value).toBe("GEMINI/*");
    expect(within(access).getAllByRole("listitem")).toHaveLength(1);
  });

  it("explains a list of only blocked models", () => {
    fakeApi(() => null);
    renderWithClient(<CreateKeyDialog open onClose={() => {}} />);
    const access = screen.getByRole("group", { name: "Model access" });
    const input = within(access).getByLabelText("Add a model or pattern");
    fireEvent.change(input, { target: { value: "!freepi/*" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(within(access).getByText("Every model is allowed except the ones below.")).toBeTruthy();
  });
});

describe("Model access on an existing key", () => {
  it("labels each key and saves an edited list with PATCH", async () => {
    let keys: ApiKey[] = [OPEN_KEY, LIMITED_KEY];
    const patches: { url: string; body: unknown }[] = [];
    fakeApi((method, url, body) => {
      if (method === "PATCH") {
        patches.push({ url, body });
        const next = { ...LIMITED_KEY, ...(body as Partial<ApiKey>) };
        keys = [OPEN_KEY, next];
        return json(next);
      }
      return json(keys);
    });
    renderWithClient(<KeysPanel />);

    const open = (await screen.findByText("omp-mac")).closest("li") as HTMLElement;
    const limited = screen.getByText("team-bot").closest("li") as HTMLElement;
    expect(within(open).getByText("All models")).toBeTruthy();
    expect(within(limited).getByText("2 models")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Edit model access for team-bot" }));
    const dialog = screen.getByRole("dialog", { name: "Model access" });
    const chips = within(dialog).getByRole("list", { name: "Model access entries" });
    expect(within(chips).getByText("gemini/*")).toBeTruthy();
    const save = within(dialog).getByRole("button", { name: "Save" }) as HTMLButtonElement;
    expect(save.disabled).toBe(true);

    fireEvent.click(within(dialog).getByRole("button", { name: "Remove !gemini/gemini-4-neon" }));
    fireEvent.click(save);
    await waitFor(() => expect(patches).toHaveLength(1));
    expect(patches[0]?.url).toContain("/api/admin/keys/key_bot_77aa");
    expect(patches[0]?.body).toEqual({ allowed_models: ["gemini/*"] });
    await waitFor(() => expect(within(limited).getByText("1 model")).toBeTruthy());
  });

  it("keeps the dialog open with the server's error when saving fails", async () => {
    fakeApi((method) =>
      method === "PATCH"
        ? json({ error: { code: "invalid_allowed_models", message: "too many entries" } }, 400)
        : json([LIMITED_KEY]),
    );
    renderWithClient(<KeysPanel />);
    fireEvent.click(await screen.findByRole("button", { name: "Edit model access for team-bot" }));
    const dialog = screen.getByRole("dialog", { name: "Model access" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove gemini/*" }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
    expect((await within(dialog).findByRole("alert")).textContent).toContain("too many entries");
    expect(screen.getByRole("dialog", { name: "Model access" })).toBeTruthy();
  });
});
