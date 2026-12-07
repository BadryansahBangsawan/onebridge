import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import {
  AlertCircle,
  ChevronLeft,
  ChevronRight,
  Pause,
  Play,
  ScrollText,
  Search,
  SlidersHorizontal,
} from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { api, type RequestRow } from "../../lib/api";
import { keysQuery, providersQuery } from "../../lib/queries";
import { subscribeRequests } from "../../lib/stream";
import { useMediaQuery } from "../../lib/useMediaQuery";
import { Button } from "../../ui/Button";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { Segmented } from "../../ui/Segmented";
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
import { RequestDetail, RequestDetailBody } from "./RequestDetail";
import { RequestTable } from "./RequestTable";

type TimeRange = "all" | "15m" | "1h" | "24h" | "7d";

const RANGE_MS: Record<Exclude<TimeRange, "all">, number> = {
  "15m": 15 * 60_000,
  "1h": 60 * 60_000,
  "24h": 24 * 60 * 60_000,
  "7d": 7 * 24 * 60 * 60_000,
};

export function LogsPage() {
  const [filters, setFilters] = useState<LogFilters>(EMPTY_FILTERS);
  const [range, setRange] = useState<TimeRange>("24h");
  const [keyId, setKeyId] = useState("");
  const [search, setSearch] = useState("");
  const [live, setLive] = useState(true);
  const [liveRows, setLiveRows] = useState<RequestRow[]>([]);
  const [selected, setSelected] = useState<RequestRow | null>(null);
  const [mobileDetailOpen, setMobileDetailOpen] = useState(false);
  const [mobileSearchOpen, setMobileSearchOpen] = useState(false);
  const desktop = useMediaQuery("(min-width: 1280px)");

  useEffect(() => {
    const t = setTimeout(() => setFilters((f) => ({ ...f, q: search })), 300);
    return () => clearTimeout(t);
  }, [search]);

  const sinceMs = useMemo(() => {
    if (range === "all") return undefined;
    return Date.now() - RANGE_MS[range];
  }, [range]);

  const applied = toRequestFilters(filters, {
    since_ms: sinceMs,
    key_id: keyId || undefined,
  });
  const appliedKey = JSON.stringify(applied);
  const providers = useQuery(providersQuery);
  const keys = useQuery(keysQuery);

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

  useEffect(() => {
    if (desktop && rows.length > 0 && (!selected || !rows.some((r) => r.id === selected.id))) {
      setSelected(rows[0] ?? null);
    }
  }, [desktop, rows, selected]);

  const filtered = hasFilters(filters) || range !== "24h" || Boolean(keyId);
  const errorsOnly = filters.status === "error";

  const headerActions = (
    <>
      <LiveBadge className="h-[30px] px-2.5" />
      <div className="hidden md:block">
        <Segmented
          ariaLabel="Log timeframe"
          value={range === "all" ? "7d" : range}
          onChange={setRange}
          options={[
            { value: "15m", label: "15m" },
            { value: "1h", label: "1h" },
            { value: "24h", label: "24h" },
            { value: "7d", label: "7d" },
          ]}
        />
      </div>
      <Button
        variant={live ? "secondary" : "primary"}
        onClick={() => setLive((v) => !v)}
        aria-pressed={live}
        className="hidden sm:inline-flex"
      >
        {live ? <Pause size={14} /> : <Play size={14} />}
        {live ? "Pause tail" : "Resume tail"}
      </Button>
      <Button
        variant={live ? "secondary" : "primary"}
        size="icon"
        onClick={() => setLive((v) => !v)}
        aria-pressed={live}
        aria-label={live ? "Pause tail" : "Resume tail"}
        className="sm:hidden"
      >
        {live ? <Pause size={16} /> : <Play size={16} />}
      </Button>
    </>
  );

  return (
    <Page>
      <PageHeader title="Logs" actions={headerActions} />

      <div className="mb-4 flex flex-wrap items-center gap-2">
        <div
          className={`${
            mobileSearchOpen || search ? "block" : "hidden"
          } relative w-full min-w-0 sm:block sm:w-[290px] sm:flex-none`}
        >
          <Search
            size={14}
            aria-hidden
            className="pointer-events-none absolute top-1/2 left-3 -translate-y-1/2 text-fg-3"
          />
          <input
            type="search"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder="Search request ID or model"
            aria-label="Search requests"
            className="h-[38px] w-full rounded-xl border border-line bg-panel pr-3 pl-9 text-[13px] placeholder:text-fg-3 focus:border-lime/50 focus:outline-none"
          />
        </div>

        <div className="flex w-full items-center gap-1.5 overflow-x-auto sm:w-auto sm:gap-2">
          <label className="sr-only" htmlFor="log-range">
            Timeframe
          </label>
          <select
            id="log-range"
            value={range}
            onChange={(e) => setRange(e.target.value as TimeRange)}
            className="h-8 shrink-0 rounded-full border border-line bg-panel pl-3 pr-7 text-[13px] font-medium text-fg focus:border-lime/50 focus:outline-none sm:h-[38px] sm:rounded-xl sm:pr-8 sm:font-normal sm:text-fg-2 md:hidden"
          >
            <option value="15m">15m</option>
            <option value="1h">1h</option>
            <option value="24h">24h</option>
            <option value="7d">7d</option>
            <option value="all">All</option>
          </select>

          <label className="sr-only" htmlFor="log-provider">
            Provider
          </label>
          <select
            id="log-provider"
            value={filters.provider}
            onChange={(e) => setFilters((f) => ({ ...f, provider: e.target.value }))}
            className="h-8 shrink-0 rounded-full border border-line bg-panel pl-3 pr-7 text-[13px] font-medium text-fg focus:border-lime/50 focus:outline-none sm:h-[38px] sm:rounded-xl sm:pr-8 sm:font-normal sm:text-fg-2"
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
            className="h-8 shrink-0 rounded-full border border-line bg-panel pl-3 pr-7 text-[13px] font-medium text-fg focus:border-lime/50 focus:outline-none sm:h-[38px] sm:rounded-xl sm:pr-8 sm:font-normal sm:text-fg-2"
          >
            {STATUS_OPTIONS.map((o) => (
              <option key={o.value} value={o.value}>
                {o.label}
              </option>
            ))}
          </select>

          <button
            type="button"
            onClick={() => setMobileSearchOpen((v) => !v)}
            aria-label="Toggle search"
            aria-expanded={mobileSearchOpen}
            className="grid size-8 shrink-0 place-items-center rounded-full border border-line bg-panel text-fg-2 sm:hidden"
          >
            <Search size={13} />
          </button>

          <label className="sr-only" htmlFor="log-key">
            API key
          </label>
          <select
            id="log-key"
            value={keyId}
            onChange={(e) => setKeyId(e.target.value)}
            className="hidden h-[38px] rounded-xl border border-line bg-panel pl-3 pr-8 text-[13px] text-fg-2 focus:border-lime/50 focus:outline-none sm:block"
          >
            <option value="">All keys</option>
            {(keys.data ?? []).map((k) => (
              <option key={k.id} value={k.id}>
                {k.name}
              </option>
            ))}
          </select>

          <button
            type="button"
            aria-pressed={errorsOnly}
            onClick={() => setFilters((f) => ({ ...f, status: f.status === "error" ? "" : "error" }))}
            className={`hidden h-[38px] shrink-0 items-center gap-2 rounded-xl px-3 text-[13px] font-medium transition-colors sm:inline-flex ${
              errorsOnly ? "bg-bad/18 text-bad" : "bg-bad/12 text-bad hover:bg-bad/16"
            }`}
          >
            <AlertCircle size={14} />
            Errors only
          </button>
        </div>

        {filtered && (
          <Button
            size="sm"
            variant="ghost"
            onClick={() => {
              setFilters(EMPTY_FILTERS);
              setSearch("");
              setRange("24h");
              setKeyId("");
            }}
          >
            <SlidersHorizontal size={13} />
            Clear
          </Button>
        )}
      </div>

      {log.isPending && (
        <section className="panel p-4" role="status" aria-label="Loading requests">
          <div className="flex flex-col gap-2">
            {["a", "b", "c", "d", "e", "f", "g", "h"].map((k) => (
              <Skeleton key={k} className="h-[46px]" />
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
                    setRange("all");
                    setKeyId("");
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
        <div className="grid items-stretch gap-4 xl:grid-cols-[minmax(0,1fr)_340px]">
          <RequestTable
            rows={rows}
            selectedId={selected?.id}
            onSelect={(row) => {
              setSelected(row);
              if (!desktop) setMobileDetailOpen(true);
            }}
            footer={
              <div className="hidden items-center justify-between gap-2 text-xs text-fg-3 sm:flex">
                <span className="num">
                  Showing 1–{rows.length.toLocaleString("en")}
                  {log.hasNextPage ? "+" : ""}
                </span>
                <div className="flex items-center gap-1.5">
                  <button
                    type="button"
                    disabled
                    aria-label="Newer requests"
                    className="grid size-8 place-items-center rounded-[10px] border border-line bg-panel text-fg-3 disabled:opacity-40"
                  >
                    <ChevronLeft size={15} />
                  </button>
                  <button
                    type="button"
                    onClick={() => log.fetchNextPage()}
                    disabled={!log.hasNextPage || log.isFetchingNextPage}
                    aria-label="Load older requests"
                    title={log.hasNextPage ? "Load older requests" : "End of the log"}
                    className="grid size-8 place-items-center rounded-[10px] border border-line bg-panel text-fg transition-colors hover:bg-panel-2 disabled:opacity-40"
                  >
                    <ChevronRight size={15} />
                  </button>
                </div>
              </div>
            }
          />

          {selected && (
            <aside className="panel hidden flex-col p-[22px] xl:flex" aria-label="Request details">
              <RequestDetailBody row={selected} onClose={() => setSelected(null)} />
            </aside>
          )}
        </div>
      )}

      {!desktop && (
        <RequestDetail row={mobileDetailOpen ? selected : null} onClose={() => setMobileDetailOpen(false)} />
      )}
    </Page>
  );
}
