import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ImportSection } from "./ImportSection";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function renderImport() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <ImportSection />
    </QueryClientProvider>,
  );
}

describe("ImportSection", () => {
  it("lists discovered sources with account counts, imports selected or all, and renders imported and skipped results", async () => {
    const postBodies: unknown[] = [];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      const json = (data: unknown) =>
        new Response(JSON.stringify(data), {
          status: 200,
          headers: { "content-type": "application/json" },
        });

      if (url.includes("/api/admin/import/sources") && method === "GET") {
        return json({
          sources: [
            { id: "gsb", path: "~/.gemini-stealth-bridge", found: true, accounts: 2 },
            { id: "freepi", path: "~/.free-pi/agent/credentials.json", found: true, accounts: 1 },
            { id: "freecode", path: "~/.freecode-bridge", found: false, accounts: 0 },
          ],
        });
      }
      if (url.includes("/api/admin/import") && method === "POST") {
        postBodies.push(JSON.parse(String(init?.body ?? "{}")));
        return json({
          imported: [
            { provider: "gemini", name: "default", updated: false },
            { provider: "gemini", name: "work", updated: true },
          ],
          skipped: [{ source: "freecode", reason: "Directory not found" }],
        });
      }
      return json({});
    });

    renderImport();

    expect(await screen.findByText("gemini-stealth-bridge")).toBeTruthy();
    expect(screen.getByText(/2 accounts/)).toBeTruthy();
    expect(screen.getByText(/1 account/)).toBeTruthy();
    expect(screen.queryByText("freecode-bridge")).toBeNull();
    expect(screen.getByText(/1 other source was not found/i)).toBeTruthy();

    // Per-source import sends { sources: ["gsb"] }
    fireEvent.click(screen.getByRole("button", { name: "Import from gemini-stealth-bridge" }));
    await waitFor(() => expect(postBodies).toHaveLength(1));
    expect(postBodies[0]).toEqual({ sources: ["gsb"] });

    // Results list shows imported, updated, and skipped items
    const results = await screen.findByRole("list", { name: "Import results" });
    expect(within(results).getByText("default")).toBeTruthy();
    expect(within(results).getByText("Imported")).toBeTruthy();
    expect(within(results).getByText("work")).toBeTruthy();
    expect(within(results).getByText("Updated")).toBeTruthy();
    expect(within(results).getByText("Directory not found")).toBeTruthy();

    // Import all sends {} (server default: all found)
    fireEvent.click(screen.getByRole("button", { name: "Import all" }));
    await waitFor(() => expect(postBodies).toHaveLength(2));
    expect(postBodies[1]).toEqual({});
  });

  it("shows empty notice when no bridge files are found on the host", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(
        JSON.stringify({
          sources: [{ id: "gsb", path: "~/.gemini-stealth-bridge", found: false, accounts: 0 }],
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      ),
    );

    renderImport();
    expect(await screen.findByText(/No old bridge folders found/i)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Import all" })).toBeNull();
  });

  it("shows Retry on source fetch failure and alert on import failure", async () => {
    let failGet = true;
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      if (url.includes("/api/admin/import/sources") && method === "GET") {
        if (failGet) {
          return new Response(JSON.stringify({ error: { code: "internal", message: "Scan failed" } }), {
            status: 500,
            headers: { "content-type": "application/json" },
          });
        }
        return new Response(
          JSON.stringify({
            sources: [{ id: "gsb", path: "~/.gemini-stealth-bridge", found: true, accounts: 1 }],
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      return new Response(JSON.stringify({ error: { code: "io_error", message: "Permission denied" } }), {
        status: 500,
        headers: { "content-type": "application/json" },
      });
    });

    renderImport();
    expect(await screen.findByText("Scan failed")).toBeTruthy();

    failGet = false;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    fireEvent.click(await screen.findByRole("button", { name: "Import from gemini-stealth-bridge" }));
    expect((await screen.findByRole("alert")).textContent).toContain("Permission denied");
  });
});
