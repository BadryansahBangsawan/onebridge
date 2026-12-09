import { afterEach, describe, expect, it, vi } from "vitest";
import { adminExtras } from "./adminExtras";

afterEach(() => {
  vi.restoreAllMocks();
});

function mockFetch(status: number, body?: unknown) {
  const spy = vi.spyOn(globalThis, "fetch").mockResolvedValue(
    status === 204
      ? new Response(null, { status: 204 })
      : new Response(JSON.stringify(body), {
          status,
          headers: { "content-type": "application/json" },
        }),
  );
  return spy;
}

describe("adminExtras", () => {
  it("PATCHes model override with URL-encoded provider and model_id containing slashes", async () => {
    const spy = mockFetch(200, {
      id: "commandcode/z-ai/glm-5.3-flash",
      provider: "commandcode",
      upstream_id: "z-ai/glm-5.3-flash",
      display: "GLM 5.3 Flash",
      context: 200_000,
      caps: { tools: "yes", vision: "no", reasoning: "yes" },
      status: "ok",
      new: false,
      gone: false,
      overridden: true,
      last_seen_ms: 1_700_000_000_000,
    });

    const res = await adminExtras.models.patchOverride("commandcode", "z-ai/glm-5.3-flash", {
      display: "GLM 5.3 Flash",
      context: 200_000,
      caps: { tools: "yes", vision: "no", reasoning: "yes" },
    });

    expect(res.overridden).toBe(true);
    expect(spy).toHaveBeenCalledWith(
      "/api/admin/models/commandcode/z-ai%2Fglm-5.3-flash",
      expect.objectContaining({
        method: "PATCH",
        body: JSON.stringify({
          display: "GLM 5.3 Flash",
          context: 200_000,
          caps: { tools: "yes", vision: "no", reasoning: "yes" },
        }),
      }),
    );
  });

  it("DELETEs model override to reset to synced values", async () => {
    const spy = mockFetch(204);
    await adminExtras.models.resetOverride("commandcode", "z-ai/glm-5.3-flash");
    expect(spy).toHaveBeenCalledWith(
      "/api/admin/models/commandcode/z-ai%2Fglm-5.3-flash/override",
      expect.objectContaining({ method: "DELETE" }),
    );
  });

  it("removes, restores and bulk-removes gone models by provider and upstream id", async () => {
    const spy = mockFetch(204);
    await adminExtras.models.remove("commandcode", "thinkingmachines/inkling-2-small");
    expect(spy).toHaveBeenLastCalledWith(
      "/api/admin/models/commandcode/thinkingmachines%2Finkling-2-small",
      expect.objectContaining({ method: "DELETE" }),
    );
    await adminExtras.models.restore("commandcode", "thinkingmachines/inkling-2-small");
    expect(spy).toHaveBeenLastCalledWith(
      "/api/admin/models/commandcode/thinkingmachines%2Finkling-2-small/restore",
      expect.objectContaining({ method: "POST" }),
    );
    spy.mockRestore();
    const bulk = mockFetch(200, { removed: 111 });
    const res = await adminExtras.models.removeGone("commandcode");
    expect(res.removed).toBe(111);
    expect(bulk).toHaveBeenLastCalledWith(
      "/api/admin/models/remove-gone",
      expect.objectContaining({ method: "POST", body: JSON.stringify({ provider: "commandcode" }) }),
    );
  });

  it("POSTs key rotate and returns the new key and one-time token", async () => {
    const spy = mockFetch(200, {
      key: {
        id: "k_2",
        name: "omp-mac",
        scopes: [{ kind: "pool" }],
        created_at_ms: 1_700_000_000_000,
        last_used_at_ms: null,
        revoked_at_ms: null,
      },
      token: "ob_new_token_value",
    });

    const res = await adminExtras.keys.rotate("k_1");
    expect(res.token).toBe("ob_new_token_value");
    expect(spy).toHaveBeenCalledWith(
      "/api/admin/keys/k_1/rotate",
      expect.objectContaining({ method: "POST" }),
    );
  });

  it("GETs import sources and POSTs import with optional source filter", async () => {
    const spy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(
        new Response(
          JSON.stringify({
            sources: [{ id: "gsb", path: "~/.gemini-stealth-bridge", found: true, accounts: 2 }],
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        ),
      )
      .mockResolvedValueOnce(
        new Response(
          JSON.stringify({
            imported: [{ provider: "gemini", name: "default", updated: false }],
            skipped: [],
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        ),
      );

    const sources = await adminExtras.importBridges.sources();
    expect(sources.sources).toHaveLength(1);
    expect(spy).toHaveBeenNthCalledWith(
      1,
      "/api/admin/import/sources",
      expect.objectContaining({ method: "GET" }),
    );

    const result = await adminExtras.importBridges.run(["gsb"]);
    expect(result.imported[0]?.name).toBe("default");
    expect(spy).toHaveBeenNthCalledWith(
      2,
      "/api/admin/import",
      expect.objectContaining({ method: "POST", body: JSON.stringify({ sources: ["gsb"] }) }),
    );
  });
});
