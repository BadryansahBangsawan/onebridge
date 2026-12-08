import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { ArrowUpRight, ChevronRight, KeyRound, Radio, Search, TrendingDown, TrendingUp } from "lucide-react";
import { type ReactNode, useMemo, useState } from "react";
import { formatMs, HEALTH_LABEL, HEALTH_TONE, kindColor, STRATEGY_LABEL } from "../../lib/entities";
import { formatAgo } from "../../lib/format";
import { compact, exact, formatClock, formatPercent, totalTokens } from "../../lib/observe";
import { deriveProviderState, groupAccountsByProvider } from "../../lib/providerHealth";
import { accountsQuery, overviewQuery, providersQuery, usageQuery } from "../../lib/queries";
import { useNow } from "../../lib/useNow";
import { Button } from "../../ui/Button";
import { AreaChart } from "../../ui/Chart";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { Pill } from "../../ui/Pill";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { SegmentBar } from "../../ui/SegmentBar";
import { Segmented } from "../../ui/Segmented";
import { Empty, ErrorState, Skeleton } from "../../ui/States";
import { CopyEndpoint } from "../shell/CopyEndpoint";
import { LiveBadge } from "../shell/LiveBadge";
import { useShell } from "../shell/ShellContext";
import { AttentionCard } from "./AttentionCard";
import { isQuiet, lastMinutes } from "./derive";

type OverviewRange = "24h" | "7d" | "30d";

const RANGE_OPTIONS: { value: OverviewRange; label: string }[] = [
  { value: "24h", label: "24h" },
  { value: "7d", label: "7d" },
  { value: "30d", label: "30d" },
];

export function OverviewPage() {
  const { openCommand } = useShell();
  const [range, setRange] = useState<OverviewRange>("24h");
  const overview = useQuery(overviewQuery);
  const providersList = useQuery(providersQuery);
  const accounts = useQuery(accountsQuery);
  const usage = useQuery(usageQuery(range === "30d" ? 30 : 7));
  const now = useNow(5000);
  const o = overview.data;

  const accountsByProvider = useMemo(() => groupAccountsByProvider(accounts.data), [accounts.data]);

  const providerMeta = useMemo(
    () => new Map((providersList.data ?? []).map((p) => [p.id, p])),
    [providersList.data],
  );

  const derivedProviders = useMemo(() => {
    if (!o) return [];
    return o.providers.map((p) => {
      const meta = providerMeta.get(p.id);
      const state = deriveProviderState(
        { ...p, enabled: meta?.enabled ?? true },
        accountsByProvider ? (accountsByProvider.get(p.id) ?? []) : undefined,
        now,
      );
      return { raw: p, meta, state };
    });
  }, [o, providerMeta, accountsByProvider, now]);

  const healthyCount = derivedProviders.filter((entry) => entry.state.health === "healthy").length;
  const totalProviders = derivedProviders.length;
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
            className="hidden h-[38px] w-[236px] items-center justify-between gap-2 rounded-xl border border-line bg-panel px-3 text-[13px] text-fg-3 transition-colors hover:border-line-2 hover:text-fg-2 md:inline-flex"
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
          <CopyEndpoint />
        </>
      }
    />
  );

  if (overview.isPending) {
    return (
      <Page>
        {header}
        <div
          className="grid gap-4 xl:grid-cols-[minmax(0,1fr)_380px]"
          role="status"
          aria-label="Loading overview"
        >
          <Skeleton className="h-[380px]" />
          <Skeleton className="h-[380px]" />
        </div>
        <div className="mt-4 grid gap-4 xl:grid-cols-[minmax(0,1fr)_380px]">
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
              <Link
                to="/settings"
                className="inline-flex h-[38px] items-center gap-2 rounded-xl bg-lime px-4 text-[13px] font-semibold text-ink hover:bg-lime-hover"
              >
                <KeyRound size={15} />
                Create an API key
              </Link>
            }
          >
            Point an OpenAI-compatible client at your endpoint with a key from Settings. Requests, provider
            health and alerts show up here.
          </Empty>
        </section>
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
  const heroRequests = rangeUsage ? rangeUsage.totals.requests : o.today.requests;
  const heroTokens = rangeUsage
    ? totalTokens({
        in: rangeUsage.totals.tokens_in,
        out: rangeUsage.totals.tokens_out,
        cached: rangeUsage.totals.tokens_cached,
        reasoning: rangeUsage.totals.tokens_reasoning,
      })
    : o.today.tokens;
  const heroErrorRate = rangeUsage ? rangeUsage.totals.error_rate : o.today.error_rate;
  const heroTtft = rangeUsage ? rangeUsage.totals.ttft_p50_ms : o.today.ttft_p50_ms;

  const chartDays = rangeUsage ? rangeUsage.daily : [];
  const chartValues = rangeUsage ? chartDays.map((d) => d.requests) : minutes.map((m) => m.requests);
  const chartErrors = rangeUsage ? undefined : minutes.map((m) => m.errors);
  const hasTraffic = chartValues.some((v) => v > 0);
  const half = Math.floor(chartValues.length / 2);
  const firstHalf = chartValues.slice(0, half).reduce((a, b) => a + b, 0);
  const secondHalf = chartValues.slice(half).reduce((a, b) => a + b, 0);
  const trendPct = firstHalf > 0 ? Math.round(((secondHalf - firstHalf) / firstHalf) * 100) : null;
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

  return (
    <Page>
      {header}

      <div className="grid min-w-0 items-stretch gap-4 xl:grid-cols-[minmax(0,1fr)_380px]">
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
                {range === "24h" ? "Requests today" : `Requests · ${range}`}
              </p>
              <div className="mt-1.5 flex items-baseline gap-2.5">
                <p className="text-[40px] leading-none font-semibold tracking-[-0.03em] sm:text-[52px] num">
                  {exact(heroRequests)}
                </p>
                {trendPct !== null && (
                  <span
                    className={`inline-flex h-[22px] items-center gap-1 rounded-full px-2 text-xs font-semibold num ${
                      trendPct >= 0 ? "bg-ok/10 text-ok" : "bg-bad/10 text-bad"
                    }`}
                  >
                    {trendPct >= 0 ? <TrendingUp size={12} /> : <TrendingDown size={12} />}
                    {trendPct >= 0 ? `+${trendPct}%` : `${trendPct}%`}
                  </span>
                )}
              </div>
            </div>
            <div className="hidden grid-cols-3 gap-7 pt-1 sm:grid">
              <div>
                <p className="text-xs text-fg-3">Tokens</p>
                <p className="mt-1 text-xl leading-none font-semibold tracking-[-0.02em] text-fg num">
                  {compact(heroTokens)}
                </p>
              </div>
              <div>
                <p className="text-xs text-fg-3">Errors</p>
                <p className="mt-1 text-xl leading-none font-semibold tracking-[-0.02em] text-fg num">
                  {formatPercent(heroErrorRate)}
                </p>
              </div>
              <div>
                <p className="text-xs text-fg-3">TTFT p50</p>
                <p className="mt-1 text-xl leading-none font-semibold tracking-[-0.02em] text-fg num">
                  {heroTtft == null ? "—" : formatMs(heroTtft)}
                </p>
              </div>
            </div>
          </div>

          {!hasTraffic ? (
            <div className="grid h-[110px] place-items-center rounded-2xl border border-dashed border-line-2 text-[13px] text-fg-3 sm:h-[250px]">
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
              height={250}
              mobileHeight={110}
              hideTicksOnMobile
            />
          )}

          <div className="mt-3.5 grid grid-cols-3 gap-2 sm:hidden">
            <div className="rounded-[12px] bg-panel-2 p-2.5">
              <p className="text-[11px] text-fg-3">Tokens</p>
              <p className="mt-1 text-base leading-none font-semibold text-fg num">{compact(heroTokens)}</p>
            </div>
            <div className="rounded-[12px] bg-panel-2 p-2.5">
              <p className="text-[11px] text-fg-3">Errors</p>
              <p className="mt-1 text-base leading-none font-semibold text-fg num">
                {formatPercent(heroErrorRate)}
              </p>
            </div>
            <div className="rounded-[12px] bg-panel-2 p-2.5">
              <p className="text-[11px] text-fg-3">TTFT</p>
              <p className="mt-1 text-base leading-none font-semibold text-fg num">
                {heroTtft == null ? "—" : formatMs(heroTtft)}
              </p>
            </div>
          </div>
        </section>

        <AttentionCard attention={o.attention} />
      </div>

      <div className="mt-4 grid min-w-0 items-stretch gap-4 xl:grid-cols-[minmax(0,1fr)_380px]">
        <section
          className="panel flex h-full min-w-0 flex-col p-[18px] sm:p-[22px]"
          aria-labelledby="providers-title"
        >
          <div className="flex items-center justify-between gap-3">
            <h2 id="providers-title" className="text-[15px] font-semibold">
              Providers
            </h2>
            <Link
              to="/providers"
              className="inline-flex items-center gap-1 text-xs font-medium text-fg-3 transition-colors hover:text-fg"
            >
              Manage
              <ArrowUpRight size={13} />
            </Link>
          </div>
          {derivedProviders.length === 0 ? (
            <PanelEmpty>No providers registered on this host yet.</PanelEmpty>
          ) : (
            <ul className="mt-3 flex flex-col gap-1">
              {derivedProviders.map(({ raw: p, meta, state }) => {
                const kind = meta?.kind ?? p.id;
                const color = kindColor(kind);
                const ttft = providerTtft.get(p.id);
                const { health, accountsReady, accountsTotal } = state;

                return (
                  <li key={p.id}>
                    <Link
                      to="/providers"
                      className="flex items-center gap-3.5 rounded-[14px] px-3 py-2.5 transition-colors hover:bg-panel-2"
                    >
                      <ProviderLogo kind={kind} name={p.display} size={34} />
                      <div className="min-w-0 flex-1 sm:w-[144px] sm:flex-none">
                        <p className="truncate text-[14px] font-semibold text-fg">{p.display}</p>
                        <div className="mt-1 sm:hidden">
                          <SegmentBar ready={accountsReady} total={accountsTotal} color={color} height={6} />
                        </div>
                        <p className="mt-0.5 hidden truncate text-[12px] text-fg-3 sm:block">
                          {meta ? `Pool · ${STRATEGY_LABEL[meta.strategy].toLowerCase()}` : kind}
                        </p>
                      </div>

                      <div className="hidden shrink-0 sm:block">
                        <Pill tone={HEALTH_TONE[health]}>{HEALTH_LABEL[health]}</Pill>
                      </div>

                      <div className="hidden w-[144px] shrink-0 flex-col gap-1.5 md:flex">
                        <SegmentBar ready={accountsReady} total={accountsTotal} color={color} height={8} />
                        <p className="text-[11px] text-fg-3 num">
                          {accountsTotal > 0
                            ? `${accountsReady} of ${accountsTotal} ${accountsTotal === 1 ? "account" : "accounts"} ready`
                            : `${meta?.models ?? 0} ${meta?.models === 1 ? "model" : "models"}`}
                        </p>
                      </div>

                      <div className="ml-auto flex shrink-0 items-center gap-4">
                        <div className="sm:hidden">
                          <Pill tone={HEALTH_TONE[health]}>{HEALTH_LABEL[health]}</Pill>
                        </div>
                        <div className="hidden w-[72px] text-right lg:block">
                          <p className="text-[14px] font-semibold num">
                            {exact(providerUsage.get(p.id)?.requests ?? 0)}
                          </p>
                          <p className="text-[11px] text-fg-3">requests</p>
                        </div>
                        <div className="hidden w-[60px] text-right lg:block">
                          <p className="text-[14px] font-semibold num">
                            {ttft != null ? formatMs(ttft) : "—"}
                          </p>
                          <p className="text-[11px] text-fg-3">TTFT</p>
                        </div>
                        <ChevronRight size={16} className="hidden text-fg-3 sm:block" />
                      </div>
                    </Link>
                  </li>
                );
              })}
            </ul>
          )}
        </section>

        <section
          className="panel flex h-full min-w-0 flex-col p-[18px] sm:p-[22px]"
          aria-labelledby="activity-title"
        >
          <div className="flex items-center justify-between gap-3">
            <h2 id="activity-title" className="text-[15px] font-semibold">
              Activity
            </h2>
            <Link
              to="/logs"
              className="inline-flex items-center gap-1 text-xs font-medium text-fg-3 transition-colors hover:text-fg"
            >
              Logs
              <ArrowUpRight size={13} />
            </Link>
          </div>
          {o.activity.length === 0 ? (
            <PanelEmpty>
              Nothing has happened yet. Account changes, health checks and backups show up here.
            </PanelEmpty>
          ) : (
            <ol className="mt-4 flex flex-1 flex-col">
              {o.activity.slice(0, 6).map((e, i, arr) => {
                const isErr = e.level === "error";
                const isWarn = e.level === "warn";
                const providerColor = e.provider ? kindColor(e.provider) : undefined;
                const dotClass = isErr ? "bg-bad" : isWarn ? "bg-warn" : providerColor ? "" : "bg-fg-3";
                const haloClass = isErr
                  ? "bg-bad/20"
                  : isWarn
                    ? "bg-warn/20"
                    : providerColor
                      ? ""
                      : "bg-fg-3/20";
                return (
                  <li key={`${e.ts_ms}-${e.kind}-${e.message}`} className="flex gap-3.5">
                    <div className="flex w-3 shrink-0 flex-col items-center pt-1">
                      <span
                        aria-hidden
                        className={`grid size-3 shrink-0 place-items-center rounded-full ${haloClass}`}
                        style={
                          !isErr && !isWarn && providerColor
                            ? { background: `${providerColor}33` }
                            : undefined
                        }
                      >
                        <span
                          className={`size-1.5 rounded-full ${dotClass}`}
                          style={
                            !isErr && !isWarn && providerColor ? { background: providerColor } : undefined
                          }
                        />
                      </span>
                      {i < arr.length - 1 && <span aria-hidden className="my-1 w-px flex-1 bg-[#2a2a2f]" />}
                    </div>
                    <div className="min-w-0 flex-1 pb-4">
                      <div className="flex items-baseline justify-between gap-4">
                        <p className="truncate text-[13px] font-medium text-fg">{e.message}</p>
                        <span className="shrink-0 text-[11px] text-fg-3 num">{formatClock(e.ts_ms)}</span>
                      </div>
                      <p className="mt-0.5 truncate text-[11.5px] text-fg-3">
                        {e.provider ? `${e.provider} · ` : ""}
                        {formatAgo(e.ts_ms)}
                      </p>
                    </div>
                  </li>
                );
              })}
            </ol>
          )}
        </section>
      </div>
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
