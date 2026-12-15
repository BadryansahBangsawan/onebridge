// Subscribes to GET /api/admin/stream (or the active peer's stream) and turns server events into TanStack Query invalidations.
import type { QueryClient, QueryKey } from "@tanstack/react-query";
import { adminPath, getActivePeer, isUnauthorized, type RequestRow } from "./api";
import { capabilitiesQuery } from "./queries";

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
  update: [["update"], ["system"]],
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

const RETRY_BASE_MS = 1_000;
const RETRY_MAX_MS = 30_000;

/**
 * Opens the stream; returns a function that closes it. EventSource retries network drops on its own; when
 * the browser gives up (non-200 response) we re-open with capped backoff, after checking the session so a
 * 401 lands on sign-in instead of looping.
 */
export function connectStream(
  qc: QueryClient,
  onStatus: (s: StreamStatus) => void,
  peerId: string | null = getActivePeer(),
): () => void {
  let es: EventSource | null = null;
  let retryTimer: ReturnType<typeof setTimeout> | null = null;
  let stopped = false;
  let attempt = 0;
  let checkingSession = false;

  const open = () => {
    if (stopped) return;
    retryTimer = null;
    es?.close();
    const current = new EventSource(adminPath("/api/admin/stream", peerId));
    es = current;
    onStatus(attempt === 0 ? "connecting" : "reconnecting");
    current.onopen = () => {
      if (stopped || es !== current) return;
      attempt = 0;
      onStatus("live");
    };
    current.onerror = () => {
      if (stopped || es !== current) return;
      if (current.readyState !== 2 /* CLOSED */) {
        onStatus("reconnecting");
        return;
      }
      // The browser stopped retrying (401 on local, or 502/503 on a down peer).
      onStatus("down");
      if (peerId) {
        void qc.invalidateQueries({ queryKey: ["peers"] });
        void qc.invalidateQueries({ queryKey: ["peer-capabilities", peerId] });
      }
      void checkSessionAndRetry(current);
    };
    current.addEventListener("event", (e: MessageEvent) => {
      if (stopped || es !== current) return;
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
  };

  const scheduleRetry = () => {
    if (stopped || retryTimer) return;
    attempt += 1;
    const delay = Math.min(RETRY_MAX_MS, RETRY_BASE_MS * 2 ** (attempt - 1));
    retryTimer = setTimeout(() => {
      retryTimer = null;
      open();
    }, delay);
  };

  const checkSessionAndRetry = async (closed: EventSource) => {
    if (checkingSession) return;
    checkingSession = true;
    try {
      await qc.fetchQuery({ ...capabilitiesQuery, staleTime: 0, retry: false });
    } catch (err) {
      if (stopped || es !== closed) return;
      if (isUnauthorized(err)) {
        stopped = true;
        return;
      }
    } finally {
      checkingSession = false;
    }
    if (stopped || es !== closed) return;
    scheduleRetry();
  };

  open();
  return () => {
    stopped = true;
    if (retryTimer) clearTimeout(retryTimer);
    retryTimer = null;
    es?.close();
    es = null;
  };
}
