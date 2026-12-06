import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError, api } from "./api";

function reply(status: number, body?: unknown, headers: Record<string, string> = {}) {
  return new Response(body === undefined ? null : JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json", ...headers },
  });
}

afterEach(() => vi.unstubAllGlobals());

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
});
