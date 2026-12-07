import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import {
  AlertCircle,
  Calendar,
  ChevronLeft,
  ChevronRight,
  Pause,
  Play,
  ScrollText,
  Search,
  SlidersHorizontal,
  X,
} from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { api, type RequestRow } from "../../lib/api";
import { kindLabel } from "../../lib/entities";
import { providersQuery, requestFacetsQuery } from "../../lib/queries";
import { subscribeRequests } from "../../lib/stream";
import { useMediaQuery } from "../../lib/useMediaQuery";
import { Button } from "../../ui/Button";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { Segmented } from "../../ui/Segmented";
import { Empty, ErrorState, Skeleton } from "../../ui/States";
import { LiveBadge } from "../shell/LiveBadge";
import { useShell } from "../shell/ShellContext";
import {
  DEFAULT_LOG_SEARCH,
  fromDateTimeLocal,
  hasFilters,
  type LogSearchState,
  matchesFilters,
  parseLogSearchParams,
  STATUS_OPTIONS,
  serializeLogSearchParams,
  type TimeRange,
  toDateTimeLocal,
  toRequestFilters,
} from "./filters";
import { RequestDetail, RequestDetailBody } from "./RequestDetail";
import { RequestTable } from "./RequestTable";

const RANGE_MS: Record<Exclude<TimeRange, "all" | "custom">, number> = {
  "15m": 15 * 60_000,
  "1h": 60 * 60_000,
  "24h": 24 * 60 * 60_000,
  "7d": 7 * 24 * 60 * 60_000,
};

const SELECT_CLASS =
  "h-8 shrink-0 rounded-full border border-line bg-panel pl-3 pr-7 text-[13px] font-medium text-fg focus:border-lime/50 focus:outline-none sm:h-[38px] sm:rounded-xl sm:pr-8 sm:font-normal sm:text-fg-2";

export function LogsPage() {
  const { host } = useShell();
  const hostKey = host?.peerId ?? "";
  const [state, setState] = useState<LogSearchState>(() => parseLogSearchParams(window.location.search));
  const [searchInput, setSearchInput] = useState(() => parseLogSearchParams(window.location.search).q);
  const [live, setLive] = useState(true);
  const [liveRows, setLiveRows] = useState<RequestRow[]>([]);
  const [selected, setSelected] = useState<RequestRow | null>(null);
  const [mobileDetailOpen, setMobileDetailOpen] = useState(false);
  const [mobileSearchOpen, setMobileSearchOpen] = useState(false);
  const desktop = useMediaQuery("(min-width: 1280px)");

  useEffect(() => {
    const onPopState = () => {
      const next = parseLogSearchParams(window.location.search);
      setState(next);
      setSearchInput(next.q);
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, []);

  useEffect(() => {
    const t = setTimeout(() => {
      setState((s) => (s.q === searchInput ? s : { ...s, q: searchInput }));
    }, 300);
    return () => clearTimeout(t);
  }, [searchInput]);

  useEffect(() => {
    const params = serializeLogSearchParams(state).toString();
    const nextSearch = params ? `?${params}` : "";
    if (window.location.search !== nextSearch) {
      window.history.replaceState(
        window.history.state,
        "",
        `${window.location.pathname}${nextSearch}${window.location.hash}`,
      );
    }
  }, [state]);

  const timeBounds = useMemo(() => {
    if (state.range === "all") return { since_ms: undefined, until_ms: undefined };
    if (state.range === "custom") return { since_ms: state.since_ms, until_ms: state.until_ms };
    return { since_ms: Date.now() - RANGE_MS[state.range], until_ms: undefined };
  }, [state.range, state.since_ms, state.until_ms]);

  const applied = useMemo(
    () =>
      toRequestFilters(
        {
          q: state.q,
          provider: state.provider,
          status: state.status,
          account_id: state.account_id,
          key_id: state.key_id,
          error_code: state.error_code,
        },
        {
          since_ms: timeBounds.since_ms,
          until_ms: timeBounds.until_ms,
        },
      ),
    [state, timeBounds],
  );
  const appliedKey = JSON.stringify(applied);
  const providers = useQuery(providersQuery);
  const facets = useQuery(requestFacetsQuery);

  const liveFilterRef = useRef({ state, timeBounds });
  liveFilterRef.current = { state, timeBounds };
  const liveRef = useRef(live);
  liveRef.current = live;

  useEffect(
    () =>
      subscribeRequests((row) => {
        const { state: s, timeBounds: bounds } = liveFilterRef.current;
        if (!liveRef.current || !matchesFilters(row, s, bounds)) return;
        setLiveRows((prev) => (prev.some((r) => r.id === row.id) ? prev : [row, ...prev].slice(0, 500)));
      }),
    [],
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: appliedKey/hostKey reset live tail when filters or host change
  useEffect(() => {
    setLiveRows([]);
    setSelected(null);
    setMobileDetailOpen(false);
  }, [appliedKey, hostKey]);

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

  const accountOptions = useMemo(() => {
    const list = facets.data?.accounts ?? [];
    if (state.account_id && !list.some((a) => a.id === state.account_id)) {
      return [{ id: state.account_id, name: state.account_id, provider: "" }, ...list];
    }
    return list;
  }, [facets.data?.accounts, state.account_id]);

  const keyOptions = useMemo(() => {
    const list = facets.data?.keys ?? [];
    if (state.key_id && !list.some((k) => k.id === state.key_id)) {
      return [{ id: state.key_id, name: state.key_id }, ...list];
    }
    return list;
  }, [facets.data?.keys, state.key_id]);

  const errorCodeOptions = useMemo(() => {
    const list = facets.data?.error_codes ?? [];
    if (state.error_code && !list.includes(state.error_code)) {
      return [state.error_code, ...list];
    }
    return list;
  }, [facets.data?.error_codes, state.error_code]);

  const filtered =
    hasFilters(state) ||
    state.range !== "24h" ||
    state.since_ms !== undefined ||
    state.until_ms !== undefined;
  const errorsOnly = state.status === "error";

  function clearFilters(resetRange: TimeRange = "24h") {
    setState({ ...DEFAULT_LOG_SEARCH, range: resetRange });
    setSearchInput("");
  }

  function changeRange(next: TimeRange) {
    setState((s) => {
      if (next === "custom") {
        const now = Date.now();
        return {
          ...s,
          range: "custom",
          since_ms: s.since_ms ?? now - RANGE_MS["24h"],
          until_ms: s.until_ms ?? now,
        };
      }
      return { ...s, range: next, since_ms: undefined, until_ms: undefined };
    });
  }

  const headerActions = (
    <>
      <LiveBadge className="h-[30px] px-2.5" />
      <div className="hidden md:block">
        <Segmented
          ariaLabel="Log timeframe"
          value={state.range}
          onChange={changeRange}
          options={[
            { value: "15m", label: "15m" },
            { value: "1h", label: "1h" },
            { value: "24h", label: "24h" },
            { value: "7d", label: "7d" },
            { value: "all", label: "All" },
            { value: "custom", label: "Custom" },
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

      <div className="mb-4 flex flex-col gap-2.5">
        <div className="flex flex-wrap items-center gap-2">
          <div
            className={`${
              mobileSearchOpen || searchInput ? "block" : "hidden"
            } relative w-full min-w-0 sm:block sm:w-[270px] sm:flex-none`}
          >
            <Search
              size={14}
              aria-hidden
              className="pointer-events-none absolute top-1/2 left-3 -translate-y-1/2 text-fg-3"
            />
            <input
              type="search"
              value={searchInput}
              onChange={(e) => setSearchInput(e.target.value)}
              placeholder="Search request ID or model"
              aria-label="Search requests"
              className="h-[38px] w-full rounded-xl border border-line bg-panel pr-8 pl-9 text-[13px] placeholder:text-fg-3 focus:border-lime/50 focus:outline-none"
            />
            {searchInput && (
              <button
                type="button"
                onClick={() => {
                  setSearchInput("");
                  setState((s) => ({ ...s, q: "" }));
                }}
                aria-label="Clear search"
                className="absolute top-1/2 right-2 grid size-6 -translate-y-1/2 place-items-center rounded-md text-fg-3 hover:text-fg"
              >
                <X size={13} />
              </button>
            )}
          </div>

          <div className="flex w-full flex-nowrap items-center gap-1.5 overflow-x-auto pb-0.5 sm:w-auto sm:flex-wrap sm:gap-2 sm:overflow-visible sm:pb-0">
            <label className="sr-only" htmlFor="log-range">
              Date range
            </label>
            <select
              id="log-range"
              value={state.range}
              onChange={(e) => changeRange(e.target.value as TimeRange)}
              className={`${SELECT_CLASS} md:hidden`}
            >
              <option value="15m">15m</option>
              <option value="1h">1h</option>
              <option value="24h">24h</option>
              <option value="7d">7d</option>
              <option value="all">All time</option>
              <option value="custom">Custom…</option>
            </select>

            <label className="sr-only" htmlFor="log-provider">
              Provider
            </label>
            <select
              id="log-provider"
              value={state.provider}
              onChange={(e) => setState((s) => ({ ...s, provider: e.target.value }))}
              className={SELECT_CLASS}
            >
              <option value="">All providers</option>
              {(providers.data ?? []).map((p) => (
                <option key={p.id} value={p.id}>
                  {p.display || p.id}
                </option>
              ))}
            </select>

            <label className="sr-only" htmlFor="log-account">
              Account
            </label>
            <select
              id="log-account"
              value={state.account_id}
              onChange={(e) => setState((s) => ({ ...s, account_id: e.target.value }))}
              className={SELECT_CLASS}
            >
              <option value="">All accounts</option>
              {accountOptions.map((a) => (
                <option key={a.id} value={a.id}>
                  {a.provider ? `${a.name} (${kindLabel(a.provider)})` : a.name}
                </option>
              ))}
            </select>

            <label className="sr-only" htmlFor="log-key">
              API key
            </label>
            <select
              id="log-key"
              value={state.key_id}
              onChange={(e) => setState((s) => ({ ...s, key_id: e.target.value }))}
              className={SELECT_CLASS}
            >
              <option value="">All keys</option>
              {keyOptions.map((k) => (
                <option key={k.id} value={k.id}>
                  {k.name}
                </option>
              ))}
            </select>

            <label className="sr-only" htmlFor="log-status">
              Status
            </label>
            <select
              id="log-status"
              value={state.status}
              onChange={(e) => setState((s) => ({ ...s, status: e.target.value }))}
              className={SELECT_CLASS}
            >
              {STATUS_OPTIONS.map((o) => (
                <option key={o.value} value={o.value}>
                  {o.label}
                </option>
              ))}
            </select>

            <label className="sr-only" htmlFor="log-error-code">
              Error code
            </label>
            <select
              id="log-error-code"
              value={state.error_code}
              onChange={(e) => setState((s) => ({ ...s, error_code: e.target.value }))}
              className={SELECT_CLASS}
            >
              <option value="">All errors</option>
              {errorCodeOptions.map((code) => (
                <option key={code} value={code}>
                  {code}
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

            <button
              type="button"
              aria-pressed={errorsOnly}
              onClick={() => setState((s) => ({ ...s, status: s.status === "error" ? "" : "error" }))}
              className={`hidden h-[38px] shrink-0 items-center gap-2 rounded-xl px-3 text-[13px] font-medium transition-colors sm:inline-flex ${
                errorsOnly ? "bg-bad/18 text-bad" : "bg-bad/12 text-bad hover:bg-bad/16"
              }`}
            >
              <AlertCircle size={14} />
              Errors only
            </button>
          </div>

          {filtered && (
            <Button size="sm" variant="ghost" onClick={() => clearFilters("24h")}>
              <SlidersHorizontal size={13} />
              Clear
            </Button>
          )}
        </div>

        {state.range === "custom" && (
          <div className="flex flex-wrap items-center gap-2 rounded-xl border border-line bg-panel px-3 py-2 text-xs">
            <Calendar size={14} className="shrink-0 text-fg-3" aria-hidden />
            <label className="flex items-center gap-1.5 text-fg-3" htmlFor="log-since">
              <span>From</span>
              <input
                id="log-since"
                type="datetime-local"
                value={toDateTimeLocal(state.since_ms)}
                onChange={(e) => setState((s) => ({ ...s, since_ms: fromDateTimeLocal(e.target.value) }))}
                className="h-8 rounded-lg border border-line-2 bg-panel-2 px-2.5 text-xs text-fg num focus:border-lime/50 focus:outline-none"
              />
            </label>
            <label className="flex items-center gap-1.5 text-fg-3" htmlFor="log-until">
              <span>To</span>
              <input
                id="log-until"
                type="datetime-local"
                value={toDateTimeLocal(state.until_ms)}
                onChange={(e) => setState((s) => ({ ...s, until_ms: fromDateTimeLocal(e.target.value) }))}
                className="h-8 rounded-lg border border-line-2 bg-panel-2 px-2.5 text-xs text-fg num focus:border-lime/50 focus:outline-none"
              />
            </label>
          </div>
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
                <Button size="sm" onClick={() => clearFilters("all")}>
                  Clear filters
                </Button>
              }
            >
              Try a different date range, account, key, provider or error code.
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
              <div className="flex items-center justify-between gap-2 text-xs text-fg-3">
                <span className="num">
                  Showing 1–{rows.length.toLocaleString("en")}
                  {log.hasNextPage ? "+" : ""}
                </span>
                <div className="flex items-center gap-1.5">
                  <button
                    type="button"
                    disabled
                    aria-label="Newer requests"
                    className="hidden size-8 place-items-center rounded-[10px] border border-line bg-panel text-fg-3 disabled:opacity-40 sm:grid"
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
