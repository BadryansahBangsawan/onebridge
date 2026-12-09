import { QueryClient } from "@tanstack/react-query";
import { createMemoryHistory, createRouter } from "@tanstack/react-router";
import { afterEach, describe, expect, it, vi } from "vitest";
import { routeTree } from "../routeTree.gen";

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("routes", () => {
  it("leads /overview to the Overview page", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(
        async () =>
          new Response(JSON.stringify({ browser_login: false, version: "0.1.15", auth: "loopback" }), {
            status: 200,
            headers: { "content-type": "application/json" },
          }),
      ),
    );
    const router = createRouter({
      routeTree,
      history: createMemoryHistory({ initialEntries: ["/overview"] }),
      context: { queryClient: new QueryClient() },
    });
    await router.load();
    expect(router.state.location.pathname).toBe("/");
    expect(router.state.matches.some((match) => match.routeId === "/_app/")).toBe(true);
  });

  it("loads /keys on the API keys route", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(
        async () =>
          new Response(JSON.stringify({ browser_login: false, version: "0.1.21", auth: "loopback" }), {
            status: 200,
            headers: { "content-type": "application/json" },
          }),
      ),
    );
    const router = createRouter({
      routeTree,
      history: createMemoryHistory({ initialEntries: ["/keys"] }),
      context: { queryClient: new QueryClient() },
    });
    await router.load();
    expect(router.state.location.pathname).toBe("/keys");
    expect(router.state.matches.some((match) => match.routeId === "/_app/keys")).toBe(true);
  });
});
