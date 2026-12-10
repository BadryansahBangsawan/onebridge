import { QueryClient } from "@tanstack/react-query";
import { afterEach, describe, expect, it, vi } from "vitest";
import { connectStream, queriesFor, type StreamStatus, subscribeRequests } from "./stream";

class FakeEventSource {
  static last: FakeEventSource | undefined;
  readyState = 0;
  onopen: (() => void) | null = null;
  onerror: (() => void) | null = null;
  listeners = new Map<string, (e: MessageEvent) => void>();
  closed = false;
  constructor(readonly url: string) {
    FakeEventSource.last = this;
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

afterEach(() => vi.unstubAllGlobals());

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

  it("checks the session when the browser gives up on the stream", () => {
    vi.stubGlobal("EventSource", FakeEventSource);
    const qc = new QueryClient();
    const spy = vi.spyOn(qc, "invalidateQueries");
    connectStream(qc, () => {});
    const es = FakeEventSource.last as FakeEventSource;
    es.readyState = 2;
    es.onerror?.();
    expect(spy).toHaveBeenCalledWith({ queryKey: ["capabilities"] });
  });

  it("connects to /api/admin/peers/{id}/stream when a peer is active and refreshes peer state on close", () => {
    vi.stubGlobal("EventSource", FakeEventSource);
    const qc = new QueryClient();
    const spy = vi.spyOn(qc, "invalidateQueries");
    const stop = connectStream(qc, () => {}, "peer/bb");
    const es = FakeEventSource.last as FakeEventSource;
    expect(es.url).toBe("/api/admin/peers/peer%2Fbb/stream");
    es.readyState = 2;
    es.onerror?.();
    expect(spy).toHaveBeenCalledWith({ queryKey: ["peers"] });
    expect(spy).toHaveBeenCalledWith({ queryKey: ["peer-capabilities", "peer/bb"] });
    expect(spy).not.toHaveBeenCalledWith({ queryKey: ["capabilities"] });
    stop();
  });
});
