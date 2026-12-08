import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  ArrowRight,
  ArrowUpRight,
  ChevronRight,
  KeyRound,
  PlugZap,
  Radio,
  Search,
  TrendingDown,
  TrendingUp,
} from "lucide-react";
import { type ReactNode, useMemo, useState } from "react";
import { type Account, type Attention, api } from "../../lib/api";
import { formatMs, HEALTH_LABEL, HEALTH_TONE, kindColor, STRATEGY_LABEL } from "../../lib/entities";
import { formatAgo } from "../../lib/format";
import { compact, exact, formatClock, formatPercent, totalTokens } from "../../lib/observe";
import { accountsQuery, overviewQuery, providersQuery, usageQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
import { AreaChart } from "../../ui/Chart";
import { CountUp, FeedRow, Reveal } from "../../ui/motion";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { Pill } from "../../ui/Pill";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { SegmentBar } from "../../ui/SegmentBar";
import { Segmented } from "../../ui/Segmented";
import { Empty, ErrorState, errorText, Skeleton } from "../../ui/States";
import { AddAccountDialog } from "../accounts/AddAccountDialog";
import { LiveBadge } from "../shell/LiveBadge";
import { useShell } from "../shell/ShellContext";
import { AttentionCard } from "./AttentionCard";
import type { OverviewV3, ProviderOverviewV3 } from "./api";
import { ConnectClientDialog } from "./ConnectClientDialog";
import { isQuiet, lastMinutes } from "./derive";

type OverviewRange = "24h" | "7d" | "30d";

const RANGE_OPTIONS: { value: OverviewRange; label: string }[] = [
  { value: "24h", label: "24h" },
  { value: "7d", label: "7d" },
  { value: "30d", label: "30d" },
];

export function OverviewPage() {
  const { openCommand } = useShell();
  const qc = useQueryClient();
  const [range, setRange] = useState<OverviewRange>("24h");
  const [connectOpen, setConnectOpen] = useState(false);
  const [reloginTarget, setReloginTarget] = useState<{ account: Account; kind: string } | null>(null);
  const [probingId, setProbingId] = useState<string | null>(null);
  const [probedIds, setProbedIds] = useState<Set<string>>(new Set());
  const [probeError, setProbeError] = useState<string | null>(null);

  const overview = useQuery(overviewQuery);
  const providersList = useQuery(providersQuery);
  const accountsList = useQuery(accountsQuery);
  const usage = useQuery(usageQuery(range === "30d" ? 30 : 7));
  const o = overview.data as OverviewV3 | undefined;

  const probeAccount = useMutation({
    mutationFn: (accountId: string) => api.accounts.probe(accountId),
    onMutate: (accountId) => {
      setProbingId(accountId);
      setProbeError(null);
    },
    onSuccess: (_data, accountId) => {
      setProbedIds((prev) => new Set(prev).add(accountId));
      void qc.invalidateQueries({ queryKey: ["overview"] });
      void qc.invalidateQueries({ queryKey: ["accounts"] });
      void qc.invalidateQueries({ queryKey: ["providers"] });
    },
    onError: (err) => setProbeError(errorText(err)),
    onSettled: () => setProbingId(null),
  });

  const providerMeta = useMemo(
    () => new Map(((providersList.data ?? []) as ProviderOverviewV3[]).map((p) => [p.id, p])),
    [providersList.data],
  );
  const accountsById = useMemo(
    () => new Map((accountsList.data ?? []).map((a) => [a.id, a])),
    [accountsList.data],
  );

  function handleRelogin(item: Attention) {
    if (!item.account_id) return;
    const acc = accountsById.get(item.account_id);
    if (!acc) return;
    const kind = providerMeta.get(acc.provider)?.kind ?? acc.provider;
    setReloginTarget({ account: acc, kind });
  }

  function handleProbe(item: Attention) {
    if (!item.account_id) return;
    probeAccount.mutate(item.account_id);
  }

  const healthyCount = o?.providers.filter((p) => p.health === "healthy").length ?? 0;
  const totalProviders = o?.providers.length ?? 0;
  const badgeLabel = totalProviders > 0 ? `Live · ${healthyCount} of ${totalProviders} healthy` : undefined;

  const header = (
    <PageHeader
      title="Overview"
      badge={<LiveBadge label={badgeLabel} />}
      actions={
        <>
          <button
            type="button"
            onClick={openCommand}
            aria-label="Search or jump to"
            className="hidden h-[38px] w-[224px] items-center justify-between gap-2 rounded-xl border border-line bg-panel px-3 text-[13px] text-fg-3 transition-colors hover:border-line-2 hover:text-fg-2 md:inline-flex"
          >
            <span className="flex items-center gap-2 truncate">
              <Search size={14} />
              <span>Search or jump to…</span>
            </span>
            <kbd className="rounded-md border border-line-2 bg-panel-2 px-1.5 py-0.5 text-[11px] font-medium text-fg-3">
              ⌘K
            </kbd>
          </button>
          <Button
            variant="secondary"
            size="icon"
            onClick={openCommand}
            aria-label="Search or jump to"
            className="md:hidden"
          >
            <Search size={16} />
          </Button>
          <div className="hidden sm:block">
            <Segmented options={RANGE_OPTIONS} value={range} onChange={setRange} ariaLabel="Timeframe" />
          </div>
          <Button variant="primary" onClick={() => setConnectOpen(true)} className="hidden sm:inline-flex">
            <PlugZap size={15} />
            Connect client
          </Button>
          <Button
            variant="primary"
            size="icon"
            onClick={() => setConnectOpen(true)}
            aria-label="Connect client"
            className="sm:hidden"
          >
            <PlugZap size={17} />
          </Button>
        </>
      }
    />
  );

  if (overview.isPending) {
    return (
      <Page>
        {header}
        <div
          className="grid grid-cols-1 gap-4 xl:grid-cols-[minmax(0,1fr)_380px]"
          role="status"
          aria-label="Loading overview"
        >
          <Skeleton className="h-[380px]" />
          <Skeleton className="h-[380px]" />
        </div>
        <div className="mt-4 grid grid-cols-1 gap-4 xl:grid-cols-[minmax(0,1fr)_380px]">
          <Skeleton className="h-[340px]" />
          <Skeleton className="h-[340px]" />
        </div>
      </Page>
    );
  }

  if (overview.isError) {
    return (
      <Page>
        {header}
        <section className="panel">
          <ErrorState
            error={overview.error}
            onRetry={() => overview.refetch()}
            retrying={overview.isFetching}
          />
        </section>
      </Page>
    );
  }

  if (!o) return null;

  if (isQuiet(o) && o.providers.length === 0) {
    return (
      <Page>
        {header}
        <section className="panel">
          <Empty
            icon={<Radio size={20} />}
            title="No traffic yet"
            action={
              <div className="flex flex-wrap items-center justify-center gap-2">
                <Button variant="primary" onClick={() => setConnectOpen(true)}>
                  <PlugZap size={15} />
                  Connect client
                </Button>
                <Link
                  to="/settings"
                  className="inline-flex h-[38px] items-center gap-2 rounded-xl border border-line bg-panel px-4 text-[13px] font-medium text-fg hover:bg-panel-2"
                >
                  <KeyRound size={15} />
                  Create an API key
                </Link>
              </div>
            }
          >
            Point an OpenAI-compatible client at your endpoint with a key from Settings. Requests, provider
            health and alerts show up here.
          </Empty>
        </section>
        <ConnectClientDialog open={connectOpen} onClose={() => setConnectOpen(false)} />
      </Page>
    );
  }

  const providerUsage = new Map((usage.data?.by_provider ?? []).map((p) => [p.provider, p]));
  const providerTtft = new Map<string, number>();
  for (const m of usage.data?.by_model ?? []) {
    if (m.ttft_p50_ms != null && !providerTtft.has(m.provider)) {
      providerTtft.set(m.provider, m.ttft_p50_ms);
    }
  }

  const minutes = lastMinutes(o.per_minute, Date.now());
  const rangeUsage = range !== "24h" ? usage.data : undefined;
  const kpis = range === "24h" ? o.kpis : undefined;

  const heroRequests = rangeUsage ? rangeUsage.totals.requests : (kpis?.requests_today ?? o.today.requests);
  const heroTokens = rangeUsage
    ? totalTokens({
        in: rangeUsage.totals.tokens_in,
        out: rangeUsage.totals.tokens_out,
        cached: rangeUsage.totals.tokens_cached,
        reasoning: rangeUsage.totals.tokens_reasoning,
      })
    : (kpis?.tokens_today ?? o.today.tokens);
  // No requests means no success rate yet: show "—", not 100%.
  const heroSuccessRate =
    heroRequests === 0
      ? Number.NaN
      : rangeUsage
        ? Math.max(0, 1 - rangeUsage.totals.error_rate)
        : kpis?.success_rate !== undefined && kpis.success_rate !== null
          ? kpis.success_rate
          : Math.max(0, 1 - o.today.error_rate);
  const successTone = Number.isFinite(heroSuccessRate) ? "text-ok" : "text-fg";
  const heroErrors = kpis?.errors_today;
  const heroTtft = rangeUsage ? rangeUsage.totals.ttft_p50_ms : (kpis?.ttft_p50_ms ?? o.today.ttft_p50_ms);
  const heroFailovers = kpis?.failovers_today;
  const deltaPct = kpis?.requests_delta_pct ?? null;

  const chartDays = rangeUsage ? rangeUsage.daily : [];
  const chartValues = rangeUsage ? chartDays.map((d) => d.requests) : minutes.map((m) => m.requests);
  const chartErrors = rangeUsage ? undefined : minutes.map((m) => m.errors);
  const hasTraffic = chartValues.some((v) => v > 0);
  const chartTicks = rangeUsage
    ? [
        chartDays[0]?.day.slice(5) ?? "",
        chartDays[Math.floor(chartDays.length / 2)]?.day.slice(5) ?? "",
        chartDays.at(-1)?.day.slice(5) ?? "",
      ].filter(Boolean)
    : [
        formatClock(minutes[0]?.minute_ms ?? 0),
        formatClock(minutes[20]?.minute_ms ?? 0),
        formatClock(minutes[40]?.minute_ms ?? 0),
        formatClock(minutes.at(-1)?.minute_ms ?? 0),
      ];

  const allProviders = (providersList.data ?? []) as ProviderOverviewV3[];
  const customCount = allProviders.filter((p) => p.removable).length;
  const builtinCount = allProviders.length - customCount;

  return (
    <Page>
      {header}

      <div className="grid grid-cols-1 min-w-0 items-stretch gap-4 xl:grid-cols-[minmax(0,1fr)_380px]">
        <Reveal>
          <section
            className="panel flex h-full min-w-0 flex-col p-[18px] sm:p-[22px]"
            aria-labelledby="traffic-title"
          >
            <div className="mb-3 flex items-center justify-between gap-2 sm:hidden">
              <LiveBadge
                label={totalProviders > 0 ? `Live · ${healthyCount} of ${totalProviders}` : undefined}
              />
              <Segmented
                options={RANGE_OPTIONS}
                value={range}
                onChange={setRange}
                size="sm"
                surface="inset"
                ariaLabel="Timeframe"
              />
            </div>

            <div className="mb-4 flex flex-wrap items-start justify-between gap-4">
              <div>
                <p id="traffic-title" className="text-xs font-medium text-fg-3">
                  {range === "24h" ? "Requests · last 24h" : `Requests · last ${range}`}
                </p>
                <div className="mt-1.5 flex items-baseline gap-2.5">
                  <p className="text-[36px] leading-none font-semibold tracking-[-0.03em] sm:text-[44px] num">
                    <CountUp value={heroRequests} format={exact} />
                  </p>
                  {deltaPct !== null && (
                    <span
                      className={`inline-flex h-[22px] items-center gap-1 rounded-full px-2 text-xs font-semibold num ${
                        deltaPct >= 0 ? "bg-ok/12 text-ok" : "bg-bad/12 text-bad"
                      }`}
                    >
                      {deltaPct >= 0 ? <TrendingUp size={12} /> : <TrendingDown size={12} />}
                      {deltaPct >= 0 ? `+${Math.round(deltaPct)}%` : `${Math.round(deltaPct)}%`}
                    </span>
                  )}
                </div>
              </div>

              <div
                className={`hidden gap-6 pt-1 sm:grid ${
                  heroFailovers !== undefined ? "grid-cols-4" : "grid-cols-3"
                }`}
              >
                <div>
                  <p className="text-xs text-fg-3">Tokens</p>
                  <p className="mt-1 text-xl leading-none font-semibold tracking-[-0.02em] text-fg num">
                    {compact(heroTokens)}
                  </p>
                </div>
                <div>
                  <p className="text-xs text-fg-3">Success</p>
                  <p
                    className={`mt-1 flex items-baseline gap-1.5 text-xl leading-none font-semibold tracking-[-0.02em] num ${successTone}`}
                  >
                    <span>{formatPercent(heroSuccessRate)}</span>
                    {heroErrors !== undefined && (
                      <span className="text-xs font-normal text-fg-3">{exact(heroErrors)} err</span>
                    )}
                  </p>
                </div>
                <div>
                  <p className="text-xs text-fg-3">TTFT p50</p>
                  <p className="mt-1 text-xl leading-none font-semibold tracking-[-0.02em] text-fg num">
                    {heroTtft == null ? "—" : formatMs(heroTtft)}
                  </p>
                </div>
                {heroFailovers !== undefined && (
                  <div>
                    <p className="text-xs text-fg-3">Failovers</p>
                    <p className="mt-1 text-xl leading-none font-semibold tracking-[-0.02em] text-[#5A9BF6] num">
                      <CountUp value={heroFailovers} format={exact} />
                    </p>
                  </div>
                )}
              </div>
            </div>

            {!hasTraffic ? (
              <div className="grid h-[110px] place-items-center rounded-2xl border border-dashed border-line-2 text-[13px] text-fg-3 sm:h-[240px]">
                {range === "24h" ? "No requests in the last hour" : `No requests in the last ${range}`}
              </div>
            ) : (
              <AreaChart
                name="Requests"
                values={chartValues}
                errors={chartErrors}
                ticks={chartTicks}
                labelFor={(i) =>
                  rangeUsage ? (chartDays[i]?.day ?? "") : formatClock(minutes[i]?.minute_ms ?? 0)
                }
                format={exact}
                height={240}
                mobileHeight={104}
                hideTicksOnMobile
              />
            )}

            <div className="mt-3.5 grid grid-cols-3 gap-2 sm:hidden">
              <div className="rounded-[12px] border border-line bg-panel-2 p-2.5">
                <p className="text-[11px] text-fg-3">Tokens</p>
                <p className="mt-1 text-base leading-none font-semibold text-fg num">{compact(heroTokens)}</p>
              </div>
              <div className="rounded-[12px] border border-line bg-panel-2 p-2.5">
                <p className="text-[11px] text-fg-3">Success</p>
                <p className={`mt-1 text-base leading-none font-semibold num ${successTone}`}>
                  {formatPercent(heroSuccessRate)}
                </p>
              </div>
              <div className="rounded-[12px] border border-line bg-panel-2 p-2.5">
                <p className="text-[11px] text-fg-3">TTFT</p>
                <p className="mt-1 text-base leading-none font-semibold text-fg num">
                  {heroTtft == null ? "—" : formatMs(heroTtft)}
                </p>
              </div>
            </div>
          </section>
        </Reveal>

        <Reveal delay={0.05}>
          <AttentionCard
            attention={o.attention}
            onRelogin={handleRelogin}
            onProbe={handleProbe}
            probingAccountId={probingId}
            probedAccountIds={probedIds}
            probeError={probeError}
          />
        </Reveal>
      </div>

      <div className="mt-4 grid grid-cols-1 min-w-0 items-stretch gap-4 xl:grid-cols-[minmax(0,1fr)_380px]">
        <Reveal delay={0.08}>
          <section
            className="panel flex h-full min-w-0 flex-col p-[18px] sm:p-[22px]"
            aria-labelledby="providers-title"
          >
            <div className="flex items-center justify-between gap-3">
              <div className="flex min-w-0 items-center gap-2.5">
                <h2 id="providers-title" className="text-[15px] font-semibold">
                  Providers
                </h2>
                {allProviders.length > 0 && (
                  <span className="hidden rounded-full border border-line-2 bg-panel-2 px-2.5 py-0.5 text-[11px] text-fg-3 sm:inline-flex num">
                    {builtinCount} built-in{customCount > 0 ? ` · ${customCount} custom` : ""}
                  </span>
                )}
              </div>
              <Link
                to="/providers"
                className="hidden items-center gap-1 text-xs font-medium text-fg-3 transition-colors hover:text-fg sm:inline-flex"
              >
                Manage
                <ArrowUpRight size={13} />
              </Link>
              <Link
                to="/providers"
                className="inline-flex items-center gap-1 text-xs font-semibold text-lime sm:hidden"
              >
                All {o.providers.length}
                <ArrowRight size={13} />
              </Link>
            </div>
            {o.providers.length === 0 ? (
              <PanelEmpty>No providers registered on this host yet.</PanelEmpty>
            ) : (
              <ul className="mt-3 flex flex-col gap-1.5">
                {o.providers.map((p) => {
                  const meta = providerMeta.get(p.id);
                  const kind = meta?.kind ?? p.id;
                  const color = kindColor(kind);
                  const ttft = meta?.stats_24h?.ttft_p50_ms ?? providerTtft.get(p.id);
                  const reqs = meta?.stats_24h?.requests ?? providerUsage.get(p.id)?.requests ?? 0;
                  // Switches and the weekly quota mean something only once the pool has accounts.
                  const agy = p.accounts_total > 0 ? meta?.antigravity : undefined;

                  return (
                    <li key={p.id}>
                      <Link
                        to="/providers"
                        className="flex items-center gap-3.5 rounded-[14px] border border-line/70 bg-panel-2/50 px-3 py-2.5 transition-colors hover:border-line-2 hover:bg-panel-2"
                      >
                        <ProviderLogo kind={kind} name={p.display} size={34} />
                        <div className="min-w-0 flex-1 sm:w-[152px] sm:flex-none">
                          <p className="truncate text-[14px] font-semibold text-fg">{p.display}</p>
                          <div className="mt-1 sm:hidden">
                            <SegmentBar
                              ready={p.accounts_ready}
                              total={p.accounts_total}
                              color={color}
                              height={6}
                            />
                          </div>
                          <p className="mt-0.5 hidden truncate text-[12px] text-fg-3 sm:block">
                            {meta ? `Pool · ${STRATEGY_LABEL[meta.strategy].toLowerCase()}` : kind}
                          </p>
                        </div>

                        <div className="hidden shrink-0 sm:block">
                          <Pill tone={HEALTH_TONE[p.health]}>{HEALTH_LABEL[p.health]}</Pill>
                        </div>

                        <div className="hidden w-[150px] shrink-0 flex-col gap-1.5 md:flex">
                          <SegmentBar
                            ready={p.accounts_ready}
                            total={p.accounts_total}
                            color={color}
                            height={8}
                          />
                          <p className="text-[11px] text-fg-3 num">
                            {p.accounts_total > 0
                              ? `${p.accounts_ready} of ${p.accounts_total} ${p.accounts_total === 1 ? "account" : "accounts"} ready`
                              : `${meta?.models ?? 0} ${meta?.models === 1 ? "model" : "models"}`}
                          </p>
                        </div>

                        <div className="ml-auto flex shrink-0 items-center gap-4">
                          <div className="sm:hidden">
                            <Pill tone={HEALTH_TONE[p.health]}>{HEALTH_LABEL[p.health]}</Pill>
                          </div>
                          {agy ? (
                            <>
                              <div className="hidden w-[72px] text-right lg:block">
                                <p className="text-[14px] font-semibold num">{agy.switches_24h}</p>
                                <p className="text-[11px] text-fg-3">switches</p>
                              </div>
                              <div className="hidden w-[60px] text-right lg:block">
                                <p className="text-[14px] font-semibold num">
                                  {agy.weekly_left_pct != null ? `${Math.round(agy.weekly_left_pct)}%` : "—"}
                                </p>
                                <p className="text-[11px] text-fg-3">week left</p>
                              </div>
                            </>
                          ) : (
                            <>
                              <div className="hidden w-[72px] text-right lg:block">
                                <p className="text-[14px] font-semibold num">{exact(reqs)}</p>
                                <p className="text-[11px] text-fg-3">requests</p>
                              </div>
                              <div className="hidden w-[60px] text-right lg:block">
                                <p className="text-[14px] font-semibold num">
                                  {ttft != null ? formatMs(ttft) : "—"}
                                </p>
                                <p className="text-[11px] text-fg-3">TTFT</p>
                              </div>
                            </>
                          )}
                          <ChevronRight size={16} className="hidden text-fg-3 sm:block" />
                        </div>
                      </Link>
                    </li>
                  );
                })}
              </ul>
            )}
          </section>
        </Reveal>

        <Reveal delay={0.11}>
          <section
            className="panel flex h-full min-w-0 flex-col p-[18px] sm:p-[22px]"
            aria-labelledby="activity-title"
          >
            <div className="flex items-center justify-between gap-3">
              <h2 id="activity-title" className="text-[15px] font-semibold">
                Live activity
              </h2>
              <Link
                to="/logs"
                className="inline-flex items-center gap-1 text-xs font-medium text-fg-3 transition-colors hover:text-fg"
              >
                All logs
                <ArrowUpRight size={13} />
              </Link>
            </div>
            {o.activity.length === 0 ? (
              <PanelEmpty>
                Nothing has happened yet. Account changes, health checks and backups show up here.
              </PanelEmpty>
            ) : (
              <ol className="mt-3.5 flex flex-1 flex-col divide-y divide-line/70">
                {o.activity.slice(0, 6).map((e, i) => {
                  const isErr = e.level === "error";
                  const isWarn = e.level === "warn";
                  const providerColor = e.provider ? kindColor(e.provider) : undefined;
                  const dotClass = isErr ? "bg-bad" : isWarn ? "bg-warn" : providerColor ? "" : "bg-lime";
                  return (
                    <FeedRow
                      key={`${e.ts_ms}-${e.kind}-${e.message}`}
                      index={i}
                      className="flex items-start gap-3 py-2.5 first:pt-0.5 last:pb-0"
                    >
                      <span
                        aria-hidden
                        className={`mt-1.5 size-2 shrink-0 rounded-full ${dotClass}`}
                        style={!isErr && !isWarn && providerColor ? { background: providerColor } : undefined}
                      />
                      <div className="min-w-0 flex-1">
                        <div className="flex items-baseline justify-between gap-3">
                          <p className="truncate text-[13px] font-medium text-fg">{e.message}</p>
                          <span className="shrink-0 font-mono text-[11px] text-fg-3 num">
                            {formatClock(e.ts_ms)}
                          </span>
                        </div>
                        <p className="mt-0.5 truncate text-[11.5px] text-fg-3">
                          {e.provider ? `${e.provider} · ` : ""}
                          {formatAgo(e.ts_ms)}
                        </p>
                      </div>
                    </FeedRow>
                  );
                })}
              </ol>
            )}
          </section>
        </Reveal>
      </div>

      <ConnectClientDialog open={connectOpen} onClose={() => setConnectOpen(false)} />
      {reloginTarget && (
        <AddAccountDialog
          open
          initialProvider={reloginTarget.account.provider}
          providerKind={reloginTarget.kind}
          reloginAccount={reloginTarget.account}
          onClose={() => setReloginTarget(null)}
        />
      )}
    </Page>
  );
}

export function PanelEmpty({ children }: { children: ReactNode }) {
  return (
    <div className="mt-3 rounded-xl border border-dashed border-line-2 px-4 py-6 text-center text-[12px] text-fg-3">
      {children}
    </div>
  );
}
