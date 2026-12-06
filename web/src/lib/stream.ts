// Subscribes to GET /api/admin/stream (SSE) and turns server events into TanStack Query invalidations.
import type { QueryClient, QueryKey } from "@tanstack/react-query";
import type { RequestRow } from "./api";

export type StreamStatus = "connecting" | "live" | "reconnecting" | "down";

export interface ServerEvent {
  ts_ms: number;
  level: "debug" | "info" | "warn" | "error";
  kind: string;
  provider?: string | null;
  account_id?: string | null;
  request_id?: string | null;
  message: string;
  data?: unknown;
}

const STALE: Record<string, QueryKey[]> = {
  key: [["keys"]],
  account: [["accounts"], ["providers"]],
  provider: [["providers"]],
  model: [["models"]],
  catalog: [["models"]],
  login: [["login"]],
  setting: [["settings"]],
  auto: [["auto-profiles"]],
  bench: [["bench"]],
  request: [["overview"], ["usage"]],
};

// Live tail: request.logged carries the row itself, so the Logs page can prepend it without a refetch.
type RequestListener = (row: RequestRow) => void;
const requestListeners = new Set<RequestListener>();

/** Subscribes to request.logged rows; returns an unsubscribe function. */
export function subscribeRequests(fn: RequestListener): () => void {
  requestListeners.add(fn);
  return () => requestListeners.delete(fn);
}

export function queriesFor(kind: string): QueryKey[] {
  return STALE[kind.split(".")[0] ?? ""] ?? [];
}

/** Opens the stream; returns a function that closes it. EventSource reconnects on its own. */
export function connectStream(qc: QueryClient, onStatus: (s: StreamStatus) => void): () => void {
  const es = new EventSource("/api/admin/stream");
  onStatus("connecting");
  es.onopen = () => onStatus("live");
  es.onerror = () => {
    if (es.readyState === 2 /* CLOSED */) {
      // The browser stopped retrying (often a 401 after the session expired): re-check auth.
      onStatus("down");
      void qc.invalidateQueries({ queryKey: ["capabilities"] });
    } else {
      onStatus("reconnecting");
    }
  };
  es.addEventListener("event", (e: MessageEvent) => {
    let ev: ServerEvent;
    try {
      ev = JSON.parse(String(e.data));
    } catch {
      return;
    }
    if (typeof ev?.kind !== "string") return;
    if (ev.kind === "request.logged") {
      const row = ev.data as RequestRow | undefined;
      if (row && typeof row.id === "string") for (const fn of requestListeners) fn(row);
    }
    for (const queryKey of queriesFor(ev.kind)) void qc.invalidateQueries({ queryKey });
  });
  return () => es.close();
}
