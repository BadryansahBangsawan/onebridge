import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { RotateCw, ScrollText, Search, SlidersHorizontal } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { api, type RequestRow } from "../../lib/api";
import { providersQuery } from "../../lib/queries";
import { subscribeRequests } from "../../lib/stream";
import { Button } from "../../ui/Button";
import { TextInput } from "../../ui/Fields";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { Empty, ErrorState, Skeleton } from "../../ui/States";
import { LiveBadge } from "../shell/LiveBadge";
import {
  EMPTY_FILTERS,
  hasFilters,
  type LogFilters,
  matchesFilters,
  STATUS_OPTIONS,
  toRequestFilters,
} from "./filters";
import { RequestDetail } from "./RequestDetail";
import { RequestTable } from "./RequestTable";

export function LogsPage() {
  const [filters, setFilters] = useState<LogFilters>(EMPTY_FILTERS);
  const [search, setSearch] = useState("");
  const [live, setLive] = useState(true);
  const [liveRows, setLiveRows] = useState<RequestRow[]>([]);
  const [selected, setSelected] = useState<RequestRow | null>(null);

  // Debounce typing so every keystroke doesn't hit the server.
  useEffect(() => {
    const t = setTimeout(() => setFilters((f) => ({ ...f, q: search })), 300);
    return () => clearTimeout(t);
  }, [search]);

  const applied = toRequestFilters(filters);
  const appliedKey = JSON.stringify(applied);
  const providers = useQuery(providersQuery);

  // The SSE handler reads the newest filters without resubscribing on every change.
  const filtersRef = useRef(filters);
  filtersRef.current = filters;
  const liveRef = useRef(live);
  liveRef.current = live;

  useEffect(
    () =>
      subscribeRequests((row) => {
        if (!liveRef.current || !matchesFilters(row, filtersRef.current)) return;
        setLiveRows((prev) => (prev.some((r) => r.id === row.id) ? prev : [row, ...prev].slice(0, 500)));
      }),
    [],
  );

  // Rows buffered for one filter set must not leak into another.
  // biome-ignore lint/correctness/useExhaustiveDependencies: appliedKey is the serialised filter change
  useEffect(() => setLiveRows([]), [appliedKey]);

  const log = useInfiniteQuery({
    queryKey: ["requests", applied],
    queryFn: ({ pageParam }) => api.requests.list({ ...applied, cursor: pageParam, limit: 100 }),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (last) => last.next_cursor ?? undefined,
    staleTime: 5_000,
  });

  const rows = useMemo(() => {
    const seen = new Set<string>();
    const out: RequestRow[] = [];
    for (const r of [...liveRows, ...(log.data?.pages.flatMap((p) => p.items) ?? [])]) {
      if (seen.has(r.id)) continue;
      seen.add(r.id);
      out.push(r);
    }
    return out;
  }, [liveRows, log.data]);

  const filtered = hasFilters(filters);

  return (
    <Page>
      <PageHeader
        title="Logs"
        badge={<LiveBadge />}
        actions={
          <Button
            size="sm"
            variant={live ? "primary" : "secondary"}
            onClick={() => setLive((v) => !v)}
            aria-pressed={live}
          >
            <span
              aria-hidden
              className={`size-1.5 rounded-full ${live ? "animate-pulse bg-ink" : "bg-fg-3"}`}
            />
            {live ? "Live tail" : "Paused"}
          </Button>
        }
      />

      <div className="mb-3.5 flex flex-wrap items-center gap-2">
        <div className="relative min-w-0 flex-1 sm:max-w-[280px]">
          <Search
            size={15}
            aria-hidden
            className="pointer-events-none absolute top-1/2 left-3 -translate-y-1/2 text-fg-3"
          />
          <TextInput
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder="Search model, key, account…"
            aria-label="Search requests"
            className="pl-9"
          />
        </div>
        <label className="sr-only" htmlFor="log-provider">
          Provider
        </label>
        <select
          id="log-provider"
          value={filters.provider}
          onChange={(e) => setFilters((f) => ({ ...f, provider: e.target.value }))}
          className="h-10 rounded-xl border border-line-2 bg-panel-2 px-3 text-sm text-fg-2 focus:border-lime/50 focus:outline-none"
        >
          <option value="">All providers</option>
          {(providers.data ?? []).map((p) => (
            <option key={p.id} value={p.id}>
              {p.display || p.id}
            </option>
          ))}
        </select>
        <label className="sr-only" htmlFor="log-status">
          Status
        </label>
        <select
          id="log-status"
          value={filters.status}
          onChange={(e) => setFilters((f) => ({ ...f, status: e.target.value }))}
          className="h-10 rounded-xl border border-line-2 bg-panel-2 px-3 text-sm text-fg-2 focus:border-lime/50 focus:outline-none"
        >
          {STATUS_OPTIONS.map((o) => (
            <option key={o.value} value={o.value}>
              {o.label}
            </option>
          ))}
        </select>
        {filtered && (
          <Button
            size="sm"
            variant="ghost"
            onClick={() => {
              setFilters(EMPTY_FILTERS);
              setSearch("");
            }}
          >
            <SlidersHorizontal size={13} />
            Clear filters
          </Button>
        )}
        <span className="ml-auto hidden text-[11px] text-fg-3 sm:block num">
          {rows.length > 0 ? `${rows.length.toLocaleString("en")} shown` : ""}
        </span>
      </div>

      {log.isPending && (
        <section className="panel p-4" role="status" aria-label="Loading requests">
          <div className="flex flex-col gap-2">
            {["a", "b", "c", "d", "e", "f", "g", "h"].map((k) => (
              <Skeleton key={k} className="h-[42px]" />
            ))}
          </div>
        </section>
      )}

      {log.isError && (
        <section className="panel">
          <ErrorState error={log.error} onRetry={() => log.refetch()} retrying={log.isFetching} />
        </section>
      )}

      {log.isSuccess && rows.length === 0 && (
        <section className="panel">
          {filtered ? (
            <Empty
              icon={<Search size={20} />}
              title="No requests match these filters"
              action={
                <Button
                  size="sm"
                  onClick={() => {
                    setFilters(EMPTY_FILTERS);
                    setSearch("");
                  }}
                >
                  Clear filters
                </Button>
              }
            >
              Try a different model, provider or status.
            </Empty>
          ) : (
            <Empty icon={<ScrollText size={20} />} title="No requests yet">
              Every request through OneBridge lands here with its model, account, status and timing. New
              requests stream in as they happen.
            </Empty>
          )}
        </section>
      )}

      {log.isSuccess && rows.length > 0 && (
        <>
          <RequestTable rows={rows} onSelect={setSelected} selectedId={selected?.id} />
          <div className="mt-3 flex items-center justify-center gap-3">
            {log.hasNextPage ? (
              <Button
                size="sm"
                onClick={() => log.fetchNextPage()}
                disabled={log.isFetchingNextPage}
                busy={log.isFetchingNextPage}
              >
                <RotateCw size={13} className={log.isFetchingNextPage ? "animate-spin" : ""} />
                {log.isFetchingNextPage ? "Loading older…" : "Load older requests"}
              </Button>
            ) : (
              <span className="text-[11px] text-fg-3">End of the log for these filters</span>
            )}
          </div>
        </>
      )}

      <RequestDetail row={selected} onClose={() => setSelected(null)} />
    </Page>
  );
}
