import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError, adminPath, api, getActivePeer, setActivePeer } from "./api";

function reply(status: number, body?: unknown, headers: Record<string, string> = {}) {
  return new Response(body === undefined ? null : JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json", ...headers },
  });
}

afterEach(() => {
  setActivePeer(null);
  localStorage.clear();
  vi.unstubAllGlobals();
});

describe("api", () => {
  it("returns parsed JSON on success", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => reply(200, { browser_login: true, version: "0.1.0", auth: "loopback" })),
    );
    await expect(api.capabilities()).resolves.toMatchObject({ version: "0.1.0", auth: "loopback" });
  });

  it("turns the OpenAI error envelope into an ApiError with status, code and message", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () =>
        reply(401, { error: { message: "bad key", type: "auth", code: "invalid_admin_key" } }),
      ),
    );
    const err = await api.login("x").catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ApiError);
    expect(err).toMatchObject({ status: 401, code: "invalid_admin_key", message: "bad key" });
  });

  it("reads Retry-After on 429", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () =>
        reply(
          429,
          { error: { message: "slow down", type: "rate", code: "rate_limited" } },
          { "retry-after": "42" },
        ),
      ),
    );
    await expect(api.login("x")).rejects.toMatchObject({ status: 429, retryAfter: 42 });
  });

  it("gives a readable error when the body is not JSON (proxy page, server down)", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response("<html>502</html>", { status: 502 })),
    );
    await expect(api.keys.list()).rejects.toMatchObject({ status: 502, code: "http_502" });
  });

  it("maps a network failure to status 0", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => {
        throw new TypeError("Failed to fetch");
      }),
    );
    await expect(api.keys.list()).rejects.toMatchObject({ status: 0, code: "network" });
  });

  it("builds the accounts filter query and skips empty values", async () => {
    const fetchMock = vi.fn(async (_path: string, _init?: RequestInit) => reply(200, []));
    vi.stubGlobal("fetch", fetchMock);
    await api.accounts.list({ provider: "freepi", status: "", q: "a b" });
    expect(fetchMock.mock.calls[0]?.[0]).toBe("/api/admin/accounts?provider=freepi&q=a+b");
    await api.accounts.list();
    expect(fetchMock.mock.calls[1]?.[0]).toBe("/api/admin/accounts");
  });

  it("patches a provider and posts a test without a body when no model is given", async () => {
    const fetchMock = vi.fn(async (_path: string, _init?: RequestInit) => reply(200, { id: "nexa" }));
    vi.stubGlobal("fetch", fetchMock);
    await api.providers.update("nexa", { enabled: false, gates: { rpm: 10 } });
    expect(fetchMock.mock.calls[0]).toEqual([
      "/api/admin/providers/nexa",
      expect.objectContaining({
        method: "PATCH",
        body: JSON.stringify({ enabled: false, gates: { rpm: 10 } }),
      }),
    ]);

    await api.providers.test("nexa");
    expect(fetchMock.mock.calls[1]?.[0]).toBe("/api/admin/providers/nexa/test");
    expect(JSON.parse(String(fetchMock.mock.calls[1]?.[1]?.body))).toEqual({});

    await api.providers.testAll();
    expect(fetchMock.mock.calls[2]?.[0]).toBe("/api/admin/test-all");
    expect(fetchMock.mock.calls[2]?.[1]?.method).toBe("POST");
    expect(JSON.parse(String(fetchMock.mock.calls[2]?.[1]?.body))).toEqual({});

    await api.providers.testAll(["freepi", "gemini"]);
    expect(fetchMock.mock.calls[3]?.[0]).toBe("/api/admin/test-all");
    expect(JSON.parse(String(fetchMock.mock.calls[3]?.[1]?.body))).toEqual({
      providers: ["freepi", "gemini"],
    });
  });

  it("drives the login flow endpoints including target_peer and peer account creation", async () => {
    const fetchMock = vi.fn(async (_path: string, _init?: RequestInit) =>
      reply(200, { id: "l1", state: "pending", target_peer: "p1" }),
    );
    vi.stubGlobal("fetch", fetchMock);
    await api.loginFlows.start({ provider: "freepi", label: "work", target_peer: "p1" });
    expect(fetchMock.mock.calls[0]?.[0]).toBe("/api/admin/login/start");
    expect(JSON.parse(String(fetchMock.mock.calls[0]?.[1]?.body))).toEqual({
      provider: "freepi",
      label: "work",
      target_peer: "p1",
    });
    await api.loginFlows.poll("l1");
    expect(fetchMock.mock.calls[1]?.[0]).toBe("/api/admin/login/l1");
    await api.loginFlows.cancel("l1");
    expect(fetchMock.mock.calls[2]?.[0]).toBe("/api/admin/login/l1");
    expect(fetchMock.mock.calls[2]?.[1]?.method).toBe("DELETE");

    await api.accounts.create({ provider: "commandcode", name: "cc1", secret: "user_123" }, "p1");
    expect(fetchMock.mock.calls[3]?.[0]).toBe("/api/admin/peers/p1/accounts");
    expect(fetchMock.mock.calls[3]?.[1]?.method).toBe("POST");
  });

  it("syncs models and keeps the upstream error code", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => reply(400, { error: { message: "nope", type: "invalid", code: "invalid_request" } })),
    );
    const err = await api.models.sync().catch((e: unknown) => e);
    expect(err).toMatchObject({ status: 400, code: "invalid_request" });
  });

  it("builds the request log query with cursor, filters, error_code and facets", async () => {
    const fetchMock = vi.fn(async (_path: string, _init?: RequestInit) =>
      reply(200, { items: [], next_cursor: null }),
    );
    vi.stubGlobal("fetch", fetchMock);
    await api.requests.list({
      provider: "gemini",
      status: "error",
      error_code: "rate_limited",
      account_id: "acc-1",
      key_id: "key-1",
      q: "slow",
      limit: 100,
      cursor: "c2",
    });
    expect(fetchMock.mock.calls[0]?.[0]).toBe(
      "/api/admin/requests?provider=gemini&account_id=acc-1&key_id=key-1&status=error&error_code=rate_limited&q=slow&cursor=c2&limit=100",
    );
    await api.requests.get("req/1");
    expect(fetchMock.mock.calls[1]?.[0]).toBe("/api/admin/requests/req%2F1");
    await api.requests.facets();
    expect(fetchMock.mock.calls[2]?.[0]).toBe("/api/admin/requests/facets");
  });

  it("asks usage for the selected window and provider", async () => {
    const fetchMock = vi.fn(async (_path: string, _init?: RequestInit) => reply(200, {}));
    vi.stubGlobal("fetch", fetchMock);
    await api.usage(112);
    await api.usage(30, "freepi");
    expect(fetchMock.mock.calls[0]?.[0]).toBe("/api/admin/usage?days=112");
    expect(fetchMock.mock.calls[1]?.[0]).toBe("/api/admin/usage?days=30&provider=freepi");
  });

  it("drives combos, aliases, prompts, settings and peers on their contract paths", async () => {
    const fetchMock = vi.fn(async (_path: string, _init?: RequestInit) => reply(200, {}));
    vi.stubGlobal("fetch", fetchMock);
    await api.combos.put("fast lane", { mode: "fallback", steps: ["a"], force: true });
    expect(fetchMock.mock.calls[0]).toEqual([
      "/api/admin/combos/fast%20lane",
      expect.objectContaining({ method: "PUT" }),
    ]);
    await api.aliases.create({ kind: "prefix", provider: "gemini", from: "gsb/", to: "gemini" });
    expect(fetchMock.mock.calls[1]?.[0]).toBe("/api/admin/aliases");
    await api.systemPrompts.list({ target_kind: "model", target: "gemini/x y" });
    expect(fetchMock.mock.calls[2]?.[0]).toBe(
      "/api/admin/system-prompts?target_kind=model&target=gemini%2Fx+y",
    );
    await api.settings.put("retention", { request_days: 7, events_days: 7, backup_keep: 3 });
    expect(fetchMock.mock.calls[3]).toEqual([
      "/api/admin/settings/retention",
      expect.objectContaining({ method: "PUT" }),
    ]);
    await api.settings.telegramTest();
    expect(fetchMock.mock.calls[4]?.[0]).toBe("/api/admin/telegram/test");
    await api.peers.test("p1");
    expect(fetchMock.mock.calls[5]?.[0]).toBe("/api/admin/peers/p1/test");
    await api.system();
    expect(fetchMock.mock.calls[6]?.[0]).toBe("/api/admin/system");
  });

  it("drives auto profiles and bench on their contract paths", async () => {
    const fetchMock = vi.fn(async (_path: string, _init?: RequestInit) => reply(200, {}));
    vi.stubGlobal("fetch", fetchMock);
    const body = {
      name: "auto/fast",
      required: { tools: false, vision: false, reasoning: false, min_context: 0 },
      allow_providers: [],
      deny_providers: [],
      weights: { success: 0.5, ttft: 0.3, bench: 0.2 },
    };
    await api.autoProfiles.put("auto/fast", body);
    expect(fetchMock.mock.calls[0]).toEqual([
      "/api/admin/auto-profiles/auto%2Ffast",
      expect.objectContaining({ method: "PUT", body: JSON.stringify(body) }),
    ]);
    await api.autoProfiles.remove("auto/fast");
    expect(fetchMock.mock.calls[1]?.[0]).toBe("/api/admin/auto-profiles/auto%2Ffast");
    expect(fetchMock.mock.calls[1]?.[1]?.method).toBe("DELETE");

    await api.bench.list();
    expect(fetchMock.mock.calls[2]?.[0]).toBe("/api/admin/bench");
    await api.bench.list("gemini/x y");
    expect(fetchMock.mock.calls[3]?.[0]).toBe("/api/admin/bench?model=gemini%2Fx+y");
    await api.bench.run();
    expect(JSON.parse(String(fetchMock.mock.calls[4]?.[1]?.body))).toEqual({});
    await api.bench.run({ model: "m", provider: "p" });
    expect(JSON.parse(String(fetchMock.mock.calls[5]?.[1]?.body))).toEqual({ model: "m", provider: "p" });

    await api.settings.put("bench", { nightly_budget: { freepi: 20 }, hour: "02:00" });
    expect(fetchMock.mock.calls[6]?.[0]).toBe("/api/admin/settings/bench");
    expect(fetchMock.mock.calls[6]?.[1]?.method).toBe("PUT");
  });

  it("sends JSON with the right method and path, and handles 204", async () => {
    const fetchMock = vi.fn(async () => reply(204));
    vi.stubGlobal("fetch", fetchMock);
    await expect(api.keys.revoke("k 1")).resolves.toBeUndefined();
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/admin/keys/k%201",
      expect.objectContaining({ method: "DELETE" }),
    );

    await api.login("secret");
    const [, init] = fetchMock.mock.calls[1] as unknown as [string, RequestInit];
    expect(init.method).toBe("POST");
    expect(new Headers(init.headers).get("content-type")).toBe("application/json");
    expect(JSON.parse(String(init.body))).toEqual({ admin_key: "secret" });
  });

  it("routes /api/admin/* through the active peer proxy, persists in localStorage, and keeps local-only endpoints unproxied", async () => {
    const fetchMock = vi.fn(async (path: string, _init?: RequestInit) =>
      reply(
        200,
        path === "/api/admin/peers"
          ? [
              {
                id: "peer/bb",
                name: "bbserver",
                url: "http://127.0.0.1:20196",
                admin_key_hint: "1234",
                cf_client_id_set: false,
                status: "healthy",
              },
            ]
          : {},
      ),
    );
    vi.stubGlobal("fetch", fetchMock);

    expect(getActivePeer()).toBeNull();
    setActivePeer("peer/bb");
    expect(getActivePeer()).toBe("peer/bb");
    expect(localStorage.getItem("ob.host.peer")).toBe("peer/bb");
    expect(adminPath("/api/admin/overview")).toBe("/api/admin/peers/peer%2Fbb/overview");

    await api.overview();
    await api.accounts.list({ provider: "gemini" });
    await api.capabilities();
    await api.localCapabilities();
    const peers = await api.peers.list();
    expect(peers[0]?.status).toBe("ok");
    await api.logout();

    expect(fetchMock.mock.calls.map(([p]) => p)).toEqual([
      "/api/admin/peers/peer%2Fbb/overview",
      "/api/admin/peers/peer%2Fbb/accounts?provider=gemini",
      "/api/admin/peers/peer%2Fbb/capabilities",
      "/api/admin/capabilities",
      "/api/admin/peers",
      "/api/admin/session",
    ]);

    // Existing peer-prefixed calls are never double-prefixed.
    await api.accounts.create({ provider: "commandcode", name: "cc1", secret: "user_1" }, "peer/bb");
    expect(fetchMock.mock.calls[6]?.[0]).toBe("/api/admin/peers/peer%2Fbb/accounts");

    setActivePeer(null);
    expect(localStorage.getItem("ob.host.peer")).toBeNull();
    await api.overview();
    expect(fetchMock.mock.calls[7]?.[0]).toBe("/api/admin/overview");
  });

  it("supports account rotate, commandcode models patch, and freepi auto_ad patch", async () => {
    const fetchMock = vi.fn(async (_path: string, _init?: RequestInit) => reply(200, { id: "a1" }));
    vi.stubGlobal("fetch", fetchMock);

    await api.accounts.rotate("a/1");
    expect(fetchMock.mock.calls[0]).toEqual([
      "/api/admin/accounts/a%2F1/rotate",
      expect.objectContaining({ method: "POST" }),
    ]);

    await api.accounts.update("a1", { models: ["deepseek/deepseek-v4-pro"] });
    expect(fetchMock.mock.calls[1]).toEqual([
      "/api/admin/accounts/a1",
      expect.objectContaining({
        method: "PATCH",
        body: JSON.stringify({ models: ["deepseek/deepseek-v4-pro"] }),
      }),
    ]);

    await api.accounts.update("a2", { auto_ad: true });
    expect(fetchMock.mock.calls[2]).toEqual([
      "/api/admin/accounts/a2",
      expect.objectContaining({
        method: "PATCH",
        body: JSON.stringify({ auto_ad: true }),
      }),
    ]);

    await api.loginFlows.start({ provider: "freepi", account_id: "acc-fp-1" });
    expect(fetchMock.mock.calls[3]?.[0]).toBe("/api/admin/login/start");
    expect(JSON.parse(String(fetchMock.mock.calls[3]?.[1]?.body))).toEqual({
      provider: "freepi",
      account_id: "acc-fp-1",
    });
  });

  it("reads self-update status with optional refresh and posts update apply", async () => {
    const fetchMock = vi.fn(async (_path: string, _init?: RequestInit) =>
      reply(200, { current: "0.1.27", latest: "0.1.28", has_update: true }),
    );
    vi.stubGlobal("fetch", fetchMock);

    await api.update.get();
    expect(fetchMock.mock.calls[0]?.[0]).toBe("/api/admin/update");

    await api.update.get(true);
    expect(fetchMock.mock.calls[1]?.[0]).toBe("/api/admin/update?refresh=1");

    await api.update.apply("0.1.28");
    expect(fetchMock.mock.calls[2]).toEqual([
      "/api/admin/update",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ version: "0.1.28" }),
      }),
    ]);
  });

  it("posts dry-run and real provider merge requests", async () => {
    const fetchMock = vi.fn(async (_path: string, _init?: RequestInit) =>
      reply(200, {
        id: "fp",
        display: "freepi",
        base_url: "https://inference.freepi.ai/v1",
        accounts: [],
        aliases: [],
        rewritten: { keys: 0, combos: 0, auto_profiles: 0 },
      }),
    );
    vi.stubGlobal("fetch", fetchMock);

    await api.providers.merge({
      id: "fp",
      display: "freepi",
      sources: ["fp1", "fp2"],
      dry_run: true,
    });
    expect(fetchMock.mock.calls[0]).toEqual([
      "/api/admin/providers/merge",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ id: "fp", display: "freepi", sources: ["fp1", "fp2"], dry_run: true }),
      }),
    ]);

    await api.providers.merge({
      id: "freepi-pool",
      display: "freepi",
      sources: ["fp1", "fp2"],
    });
    expect(JSON.parse(String(fetchMock.mock.calls[1]?.[1]?.body))).toEqual({
      id: "freepi-pool",
      display: "freepi",
      sources: ["fp1", "fp2"],
    });
  });
});
