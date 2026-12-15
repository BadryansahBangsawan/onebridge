import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRouter, RouterProvider } from "@tanstack/react-router";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { routeTree } from "../routeTree.gen";

const CAPS = {
  browser_login: false,
  version: "0.1.27",
  auth: "loopback",
  api_base: "http://127.0.0.1:21201/v1",
  host_name: "local",
};

function jsonReply(body: unknown) {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "content-type": "application/json" },
  });
}

class FakeEventSource {
  readyState = 0;
  onopen: (() => void) | null = null;
  onerror: (() => void) | null = null;
  addEventListener() {}
  close() {
    this.readyState = 2;
  }
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  document.title = "OneBridge";
});

function stubBrowserApis() {
  vi.stubGlobal("EventSource", FakeEventSource);
  Object.defineProperty(window, "matchMedia", {
    writable: true,
    value: () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }),
  });
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

describe("_app unreachable recovery", () => {
  it("loads the requested page after Retry once the server answers", async () => {
    stubBrowserApis();
    let down = true;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string) => {
        const path = String(input);
        if (path.startsWith("/api/admin/capabilities")) {
          if (down) {
            return new Response(JSON.stringify({ error: "OneBridge is starting" }), {
              status: 503,
              headers: { "content-type": "application/json" },
            });
          }
          return jsonReply(CAPS);
        }
        if (path.startsWith("/api/admin/keys")) return jsonReply([]);
        return jsonReply([]);
      }),
    );

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const router = createRouter({
      routeTree,
      history: createMemoryHistory({ initialEntries: ["/keys"] }),
      context: { queryClient: qc },
    });

    render(
      <QueryClientProvider client={qc}>
        <RouterProvider router={router} />
      </QueryClientProvider>,
    );

    await waitFor(() => expect(document.title).toBe("Can't reach OneBridge"));
    down = false;
    fireEvent.click(screen.getByRole("button", { name: /Retry/i }));

    await waitFor(() => expect(screen.getByRole("heading", { name: "API keys" })).toBeTruthy());
  });

  it("shows the Booting mark while the first capabilities request is pending", async () => {
    stubBrowserApis();
    const { promise: pendingCaps, resolve: resolveCaps } = deferred<Response>();
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string) => {
        const path = String(input);
        if (path.startsWith("/api/admin/capabilities")) return pendingCaps;
        return jsonReply([]);
      }),
    );

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const router = createRouter({
      routeTree,
      history: createMemoryHistory({ initialEntries: ["/keys"] }),
      context: { queryClient: qc },
    });

    render(
      <QueryClientProvider client={qc}>
        <RouterProvider router={router} />
      </QueryClientProvider>,
    );

    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(screen.getByRole("status", { name: "Loading OneBridge" })).toBeTruthy();
    resolveCaps(jsonReply(CAPS));
    await waitFor(() => expect(screen.getByRole("heading", { name: "API keys" })).toBeTruthy());
  });

  it("keeps the Booting mark visible while the first capabilities request is retried", async () => {
    stubBrowserApis();
    const { promise: secondTry, resolve: resolveSecond } = deferred<Response>();
    let calls = 0;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: string) => {
        const path = String(input);
        if (path.startsWith("/api/admin/capabilities")) {
          calls += 1;
          if (calls === 1) return new Response("{}", { status: 503 });
          return secondTry;
        }
        return jsonReply([]);
      }),
    );

    const qc = new QueryClient({ defaultOptions: { queries: { retry: 1, retryDelay: 10 } } });
    const router = createRouter({
      routeTree,
      history: createMemoryHistory({ initialEntries: ["/keys"] }),
      context: { queryClient: qc },
    });

    render(
      <QueryClientProvider client={qc}>
        <RouterProvider router={router} />
      </QueryClientProvider>,
    );

    await new Promise((resolve) => setTimeout(resolve, 60));
    expect(calls).toBe(2);
    expect(screen.getByRole("status", { name: "Loading OneBridge" })).toBeTruthy();
    resolveSecond(jsonReply(CAPS));
    await waitFor(() => expect(screen.getByRole("heading", { name: "API keys" })).toBeTruthy());
  });
});
