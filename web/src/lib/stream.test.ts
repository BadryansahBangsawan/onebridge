import { QueryCache, QueryClient } from "@tanstack/react-query";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "./api";
import { connectStream, queriesFor, type StreamStatus, subscribeRequests } from "./stream";

class FakeEventSource {
  static last: FakeEventSource | undefined;
  static instances: FakeEventSource[] = [];
  readyState = 0;
  onopen: (() => void) | null = null;
  onerror: (() => void) | null = null;
  listeners = new Map<string, (e: MessageEvent) => void>();
  closed = false;
  constructor(readonly url: string) {
    FakeEventSource.last = this;
    FakeEventSource.instances.push(this);
  }
  addEventListener(type: string, fn: (e: MessageEvent) => void) {
    this.listeners.set(type, fn);
  }
  close() {
    this.closed = true;
    this.readyState = 2;
  }
  emit(data: unknown) {
    this.listeners.get("event")?.(new MessageEvent("event", { data: JSON.stringify(data) }));
  }
}

function capsReply() {
  return new Response(
    JSON.stringify({ browser_login: true, version: "0.1.27", auth: "session", api_base: "http://x/v1" }),
    { status: 200, headers: { "content-type": "application/json" } },
  );
}

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  FakeEventSource.last = undefined;
  FakeEventSource.instances = [];
});

describe("queriesFor", () => {
  it("maps event kinds to the queries they make stale", () => {
    expect(queriesFor("key.created")).toEqual([["keys"]]);
    expect(queriesFor("account.status")).toEqual([["accounts"], ["providers"]]);
    expect(queriesFor("provider.health")).toEqual([["providers"]]);
    expect(queriesFor("catalog.changed")).toEqual([["models"]]);
    expect(queriesFor("login.state")).toEqual([["login"]]);
    expect(queriesFor("auto.changed")).toEqual([["auto-profiles"]]);
    expect(queriesFor("bench.done")).toEqual([["bench"]]);
    expect(queriesFor("update.available")).toEqual([["update"], ["system"]]);
    expect(queriesFor("something.else")).toEqual([]);
  });
});

describe("connectStream", () => {
  it("reports status, invalidates queries on events, and closes on stop", () => {
    vi.stubGlobal("EventSource", FakeEventSource);
    const qc = new QueryClient();
    const spy = vi.spyOn(qc, "invalidateQueries");
    const seen: StreamStatus[] = [];
    const stop = connectStream(qc, (s) => seen.push(s));
    const es = FakeEventSource.last as FakeEventSource;
    expect(es.url).toBe("/api/admin/stream");

    es.readyState = 1;
    es.onopen?.();
    es.emit({ kind: "key.revoked", ts_ms: 1, level: "info", message: "x" });
    expect(spy).toHaveBeenCalledWith({ queryKey: ["keys"] });

    es.emit("not an event"); // malformed data is ignored, not thrown
    es.readyState = 0;
    es.onerror?.();
    stop();
    expect(es.closed).toBe(true);
    expect(seen).toEqual(["connecting", "live", "reconnecting"]);
  });

  it("hands request.logged rows to live-tail subscribers and ignores malformed payloads", () => {
    vi.stubGlobal("EventSource", FakeEventSource);
    const qc = new QueryClient();
    const seen: string[] = [];
    const stop = subscribeRequests((row) => seen.push(row.id));
    connectStream(qc, () => {});
    const es = FakeEventSource.last as FakeEventSource;
    es.emit({ kind: "request.logged", ts_ms: 1, level: "info", message: "x", data: { id: "req_1" } });
    es.emit({ kind: "request.logged", ts_ms: 2, level: "info", message: "x", data: {} });
    es.emit({ kind: "request.logged", ts_ms: 3, level: "info", message: "x" });
    expect(seen).toEqual(["req_1"]);
    stop();
    es.emit({ kind: "request.logged", ts_ms: 4, level: "info", message: "x", data: { id: "req_2" } });
    expect(seen).toEqual(["req_1"]);
    expect(queriesFor("request.logged")).toEqual([["overview"], ["usage"]]);
  });

  it("checks the session when the browser gives up on the stream", async () => {
    vi.useFakeTimers();
    vi.stubGlobal("EventSource", FakeEventSource);
    const fetchMock = vi.fn(async () => capsReply());
    vi.stubGlobal("fetch", fetchMock);
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const seen: StreamStatus[] = [];
    const stop = connectStream(qc, (s) => seen.push(s));
    const es = FakeEventSource.last as FakeEventSource;
    es.readyState = 2;
    es.onerror?.();
    await vi.advanceTimersByTimeAsync(0);
    expect(fetchMock).toHaveBeenCalled();
    expect(seen).toEqual(["connecting", "down"]);
    stop();
  });

  it("reopens after the browser gives up, with growing waits capped at 30 s and one stream at a time", async () => {
    vi.useFakeTimers();
    vi.stubGlobal("EventSource", FakeEventSource);
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => capsReply()),
    );
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const stop = connectStream(qc, () => {});
    const fail = async () => {
      const es = FakeEventSource.last as FakeEventSource;
      es.readyState = 2;
      es.onerror?.();
      await vi.advanceTimersByTimeAsync(0);
    };

    await fail();
    expect(FakeEventSource.instances).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(999);
    expect(FakeEventSource.instances).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(FakeEventSource.instances).toHaveLength(2);
    expect(FakeEventSource.instances.filter((e) => !e.closed)).toHaveLength(1);

    await fail();
    await vi.advanceTimersByTimeAsync(1999);
    expect(FakeEventSource.instances).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(1);
    expect(FakeEventSource.instances).toHaveLength(3);

    await fail();
    await vi.advanceTimersByTimeAsync(4000);
    expect(FakeEventSource.instances).toHaveLength(4);

    await fail();
    await vi.advanceTimersByTimeAsync(8000);
    expect(FakeEventSource.instances).toHaveLength(5);

    // Attempts beyond five keep waiting 30 s, never more.
    for (let i = 0; i < 3; i++) {
      await fail();
      await vi.advanceTimersByTimeAsync(30_000);
    }
    expect(FakeEventSource.instances).toHaveLength(8);

    await fail();
    await vi.advanceTimersByTimeAsync(29_999);
    expect(FakeEventSource.instances).toHaveLength(8);
    await vi.advanceTimersByTimeAsync(1);
    expect(FakeEventSource.instances).toHaveLength(9);
    expect(FakeEventSource.instances.filter((e) => !e.closed)).toHaveLength(1);
    stop();
  });

  it("stops retrying on a 401 and surfaces it through the query cache", async () => {
    vi.useFakeTimers();
    vi.stubGlobal("EventSource", FakeEventSource);
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response("{}", { status: 401 })),
    );
    const errors: unknown[] = [];
    const qc = new QueryClient({
      queryCache: new QueryCache({ onError: (err) => errors.push(err) }),
      defaultOptions: { queries: { retry: false } },
    });
    const stop = connectStream(qc, () => {});
    const es = FakeEventSource.last as FakeEventSource;
    es.readyState = 2;
    es.onerror?.();
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(errors).toHaveLength(1);
    expect(errors[0]).toBeInstanceOf(ApiError);
    expect((errors[0] as ApiError).status).toBe(401);
    expect(FakeEventSource.instances).toHaveLength(1);
    stop();
  });

  it("cancels a pending reconnect when the caller stops the stream", async () => {
    vi.useFakeTimers();
    vi.stubGlobal("EventSource", FakeEventSource);
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => capsReply()),
    );
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const stop = connectStream(qc, () => {});
    const es = FakeEventSource.last as FakeEventSource;
    es.readyState = 2;
    es.onerror?.();
    await vi.advanceTimersByTimeAsync(0);
    stop();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(FakeEventSource.instances).toHaveLength(1);
  });

  it("connects to /api/admin/peers/{id}/stream when a peer is active and refreshes peer state on close", async () => {
    vi.useFakeTimers();
    vi.stubGlobal("EventSource", FakeEventSource);
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => capsReply()),
    );
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const spy = vi.spyOn(qc, "invalidateQueries");
    const stop = connectStream(qc, () => {}, "peer/bb");
    const es = FakeEventSource.last as FakeEventSource;
    expect(es.url).toBe("/api/admin/peers/peer%2Fbb/stream");
    es.readyState = 2;
    es.onerror?.();
    expect(spy).toHaveBeenCalledWith({ queryKey: ["peers"] });
    expect(spy).toHaveBeenCalledWith({ queryKey: ["peer-capabilities", "peer/bb"] });
    await vi.advanceTimersByTimeAsync(0);
    expect(spy).not.toHaveBeenCalledWith({ queryKey: ["capabilities"] });
    stop();
  });
});
