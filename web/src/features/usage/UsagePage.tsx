import { useQuery } from "@tanstack/react-query";
import { ChartSpline, TrendingDown, TrendingUp } from "lucide-react";
import { useState } from "react";
import type { UsageDay } from "../../lib/api";
import { formatMs, kindColor, kindLabel } from "../../lib/entities";
import { compact, exact, formatDay, formatPercent, safeShare, totalTokens } from "../../lib/observe";
import { providersQuery, usageQuery } from "../../lib/queries";
import { Heatmap, HeatmapLegend } from "../../ui/Chart";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { Segmented } from "../../ui/Segmented";
import { Empty, ErrorState, Skeleton } from "../../ui/States";
import { shortModelName } from "../logs/RequestTable";

const SERIES = [
  { key: "tokens_in", label: "In", color: "#7aa2ff" },
  { key: "tokens_out", label: "Out", color: "#2dd4bf" },
  { key: "tokens_cached", label: "Cached", color: "#f472b6" },
  { key: "tokens_reasoning", label: "Reasoning", color: "#a78bfa" },
] as const;

type Days = 7 | 30 | 112;

const dayTotal = (d: UsageDay) =>
  totalTokens({
    in: d.tokens_in,
    out: d.tokens_out,
    cached: d.tokens_cached,
    reasoning: d.tokens_reasoning,
  });

function halfDelta(values: number[]): number | null {
  if (values.length < 2) return null;
  const mid = Math.floor(values.length / 2);
  const first = values.slice(0, mid).reduce((a, b) => a + b, 0);
  const second = values.slice(mid).reduce((a, b) => a + b, 0);
  if (first <= 0) return null;
  return Math.round(((second - first) / first) * 100);
}

export function UsagePage() {
  const [days, setDays] = useState<Days>(30);
  const [provider, setProvider] = useState("");
  const usage = useQuery(usageQuery(days, provider || undefined));
  const heatmap = useQuery(usageQuery(112, provider || undefined));
  const providers = useQuery(providersQuery);

  const header = (
    <PageHeader
      title="Usage"
      actions={
        <>
          <Segmented
            ariaLabel="Usage timeframe"
            value={String(days)}
            onChange={(v) => setDays(Number(v) as Days)}
            options={[
              { value: "7", label: "7d" },
              { value: "30", label: "30d" },
              { value: "112", label: "16w" },
            ]}
          />
          <label className="hidden items-center gap-2 text-xs text-fg-3 sm:flex">
            <span className="sr-only">Provider</span>
            <select
              aria-label="Filter by provider"
              value={provider}
              onChange={(e) => setProvider(e.target.value)}
              className="h-[38px] rounded-xl border border-line bg-panel pl-3 pr-8 text-[13px] text-fg-2 focus:border-lime/50 focus:outline-none"
            >
              <option value="">All providers</option>
              {(providers.data ?? []).map((p) => (
                <option key={p.id} value={p.id}>
                  {p.display || p.id}
                </option>
              ))}
            </select>
          </label>
        </>
      }
    />
  );

  if (usage.isPending) {
    return (
      <Page>
        {header}
        <div className="grid grid-cols-2 gap-3.5 lg:grid-cols-4" role="status" aria-label="Loading usage">
          {["tokens", "requests", "success", "ttft"].map((k) => (
            <Skeleton key={k} className="h-[112px]" />
          ))}
        </div>
        <div className="mt-4 grid gap-4 xl:grid-cols-[minmax(0,1fr)_372px]">
          <Skeleton className="h-[240px]" />
          <Skeleton className="h-[240px]" />
        </div>
        <div className="mt-4 grid gap-4 xl:grid-cols-[minmax(0,1fr)_440px]">
          <Skeleton className="h-[260px]" />
          <Skeleton className="h-[260px]" />
        </div>
      </Page>
    );
  }

  if (usage.isError) {
    return (
      <Page>
        {header}
        <section className="panel">
          <ErrorState error={usage.error} onRetry={() => usage.refetch()} retrying={usage.isFetching} />
        </section>
      </Page>
    );
  }

  const u = usage.data;
  if (!u) return null;

  if (u.totals.requests === 0) {
    return (
      <Page>
        {header}
        <section className="panel">
          <Empty icon={<ChartSpline size={20} />} title="No usage yet">
            {provider
              ? `This provider has no requests in the last ${days} days.`
              : "Token totals, daily heat and per-model performance build up from the request log."}
          </Empty>
        </section>
      </Page>
    );
  }

  const providerName = (id: string) => {
    const found = (providers.data ?? []).find((p) => p.id === id);
    return found?.display || kindLabel(found?.kind ?? id);
  };
  const providerKind = (id: string) => (providers.data ?? []).find((p) => p.id === id)?.kind ?? id;

  const tokens = totalTokens({
    in: u.totals.tokens_in,
    out: u.totals.tokens_out,
    cached: u.totals.tokens_cached,
    reasoning: u.totals.tokens_reasoning,
  });
  const successRate = Math.max(0, 1 - u.totals.error_rate);
  const trend = u.daily.slice(-30);
  const trendMax = Math.max(1, ...trend.map(dayTotal));
  const shareTotal = u.by_provider.reduce((s, p) => s + p.tokens, 0);
  const shareByTokens = shareTotal > 0;
  const shareSum = shareByTokens ? shareTotal : u.by_provider.reduce((s, p) => s + p.requests, 0);
  const rangeLabel = days === 112 ? "16 weeks" : `${days} days`;

  const heatmapDays = heatmap.data?.daily ?? u.daily;
  const tokensDelta = halfDelta(u.daily.map(dayTotal));
  const reqDelta = halfDelta(u.daily.map((d) => d.requests));
  const xTicks = (
    trend.length >= 5
      ? [
          trend[0],
          trend[Math.floor(trend.length * 0.25)],
          trend[Math.floor(trend.length * 0.5)],
          trend[Math.floor(trend.length * 0.75)],
          trend.at(-1),
        ].filter((d): d is UsageDay => Boolean(d))
      : trend
  )
    .filter((d, i, arr) => arr.findIndex((x) => x.day === d.day) === i)
    .map((d) => ({ day: d.day, label: formatDay(d.day) }));

  return (
    <Page>
      {header}

      <div className="mb-3 sm:hidden">
        <label className="flex items-center gap-2 text-xs text-fg-3">
          <span className="sr-only">Provider</span>
          <select
            aria-label="Filter by provider (mobile)"
            value={provider}
            onChange={(e) => setProvider(e.target.value)}
            className="h-[36px] w-full rounded-xl border border-line bg-panel pl-3 pr-8 text-[13px] text-fg-2 focus:border-lime/50 focus:outline-none"
          >
            <option value="">All providers</option>
            {(providers.data ?? []).map((p) => (
              <option key={p.id} value={p.id}>
                {p.display || p.id}
              </option>
            ))}
          </select>
        </label>
      </div>

      <div className="grid grid-cols-2 gap-2.5 sm:gap-4 lg:grid-cols-4">
        <UsageKpi label="Tokens" value={compact(tokens)} delta={tokensDelta} />
        <UsageKpi label="Requests" value={exact(u.totals.requests)} delta={reqDelta} />
        <UsageKpi label="Success rate" value={formatPercent(successRate)} />
        <UsageKpi
          label="TTFT p50"
          value={u.totals.ttft_p50_ms == null ? "—" : formatMs(u.totals.ttft_p50_ms)}
        />
      </div>

      <div className="mt-4 grid items-stretch gap-4 xl:grid-cols-[minmax(0,1fr)_372px]">
        <section className="panel flex h-full flex-col p-4 sm:p-[22px]" aria-labelledby="heatmap-title">
          <div className="mb-3 flex items-center justify-between gap-3 sm:mb-4 sm:items-end">
            <div>
              <h2 id="heatmap-title" className="text-[15px] font-semibold sm:text-base">
                Tokens per day
              </h2>
              <p className="mt-0.5 hidden text-xs text-fg-3 sm:block">Last 16 weeks</p>
            </div>
            <span className="text-xs text-fg-3 sm:hidden">16 weeks</span>
            <div className="hidden sm:block">
              <HeatmapLegend />
            </div>
          </div>
          <Heatmap
            days={heatmapDays.map((d) => ({ day: d.day, value: dayTotal(d) }))}
            format={(n) => `${exact(n)} tokens`}
            showLegend={false}
          />
        </section>

        <section className="panel flex h-full flex-col p-4 sm:p-[22px]" aria-labelledby="share-title">
          <h2 id="share-title" className="text-[15px] font-semibold sm:text-base">
            By provider
          </h2>
          <p className="mt-0.5 hidden text-xs text-fg-3 sm:block">
            {shareByTokens ? `${compact(tokens)} tokens · ${rangeLabel}` : `By requests · ${rangeLabel}`}
          </p>
          {u.by_provider.length === 0 ? (
            <PanelEmpty>No provider breakdown for this range.</PanelEmpty>
          ) : (
            <>
              <div
                className="mt-3 flex h-2 w-full gap-[3px] sm:mt-4 sm:h-2.5"
                role="img"
                aria-label="Provider share"
              >
                {u.by_provider.map((p) => (
                  <div
                    key={p.provider}
                    className="h-full rounded-[5px]"
                    style={{
                      width: `${safeShare(shareByTokens ? p.tokens : p.requests, shareSum)}%`,
                      background: kindColor(providerKind(p.provider)),
                    }}
                    title={`${providerName(p.provider)}: ${formatPercent(
                      shareSum > 0 ? (shareByTokens ? p.tokens : p.requests) / shareSum : 0,
                    )}`}
                  />
                ))}
              </div>
              <ul className="mt-3 flex flex-col gap-1.5 sm:mt-4 sm:gap-2">
                {u.by_provider.map((p) => (
                  <li key={p.provider} className="flex items-center gap-2.5 py-0.5 text-[13px]">
                    <ProviderLogo kind={providerKind(p.provider)} name={providerName(p.provider)} size={24} />
                    <span className="min-w-0 flex-1 truncate font-medium text-fg">
                      {providerName(p.provider)}
                    </span>
                    <span className="text-xs text-fg-3 num">
                      {shareByTokens ? compact(p.tokens) : `${compact(p.requests)} req`}
                    </span>
                    <span className="w-11 text-right text-xs font-semibold text-fg num">
                      {formatPercent(shareSum > 0 ? (shareByTokens ? p.tokens : p.requests) / shareSum : 0)}
                    </span>
                  </li>
                ))}
              </ul>
            </>
          )}
        </section>
      </div>

      <div className="mt-4 grid items-stretch gap-4 xl:grid-cols-[minmax(0,1fr)_440px]">
        <section className="panel hidden h-full flex-col p-[22px] md:flex" aria-labelledby="trend-title">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div>
              <h2 id="trend-title" className="text-base font-semibold">
                Daily tokens
              </h2>
              <p className="mt-0.5 text-xs text-fg-3">Stacked token types · last {trend.length} days</p>
            </div>
            <div className="flex flex-wrap items-center gap-3.5 text-xs text-fg-2">
              {SERIES.map((s) => (
                <span key={s.key} className="inline-flex items-center gap-1.5">
                  <span aria-hidden className="size-2 rounded-[2px]" style={{ background: s.color }} />
                  {s.label}
                </span>
              ))}
            </div>
          </div>

          <div className="mt-5 flex flex-1 items-stretch gap-3">
            <div className="flex flex-col justify-between pb-6 text-[11px] text-fg-3 num">
              <span>{compact(trendMax)}</span>
              {trendMax > 3 && <span>{compact(Math.round(trendMax * 0.75))}</span>}
              {trendMax > 1 && <span>{compact(Math.round(trendMax * 0.5))}</span>}
              {trendMax > 3 && <span>{compact(Math.round(trendMax * 0.25))}</span>}
              <span>0</span>
            </div>
            <div className="flex flex-1 flex-col">
              <div
                className="flex h-[320px] flex-1 items-end gap-[5px]"
                role="img"
                aria-label="Daily token trend"
              >
                {trend.map((d) => {
                  const total = dayTotal(d);
                  return (
                    <div
                      key={d.day}
                      className="flex h-full flex-1 flex-col-reverse justify-start gap-[2px]"
                      title={`${formatDay(d.day)}: ${exact(total)} tokens (${SERIES.map(
                        (s) => `${s.label} ${exact(d[s.key])}`,
                      ).join(", ")})`}
                    >
                      {SERIES.map((s) =>
                        d[s.key] > 0 ? (
                          <div
                            key={s.key}
                            className="rounded-[3px]"
                            style={{
                              height: `${(d[s.key] / trendMax) * 100}%`,
                              background: s.color,
                              opacity: 0.85,
                              minHeight: 3,
                            }}
                          />
                        ) : null,
                      )}
                    </div>
                  );
                })}
              </div>
              {xTicks.length > 0 && (
                <div className="mt-2.5 flex items-center justify-between text-[11px] text-fg-3 num">
                  {xTicks.map((t) => (
                    <span key={t.day}>{t.label}</span>
                  ))}
                </div>
              )}
            </div>
          </div>
        </section>

        <section
          className="panel flex h-full flex-col overflow-hidden p-4 sm:p-[22px]"
          aria-labelledby="models-title"
        >
          <div className="mb-3">
            <h2 id="models-title" className="text-[15px] font-semibold sm:text-base">
              Per model
            </h2>
            <p className="mt-0.5 text-xs text-fg-3">Speed and reliability · {rangeLabel}</p>
          </div>
          <div className="overflow-x-auto">
            <table className="w-full text-left text-[13px]">
              <thead>
                <tr className="text-[11px] text-fg-3">
                  <th className="py-2 pr-2 font-medium">Model</th>
                  <th className="px-2 py-2 text-right font-medium whitespace-nowrap">TTFT</th>
                  <th className="px-2 py-2 text-right font-medium whitespace-nowrap">tok/s</th>
                  <th className="py-2 pl-2 text-right font-medium whitespace-nowrap">Success</th>
                </tr>
              </thead>
              <tbody>
                {u.by_model.slice(0, 10).map((m) => (
                  <tr key={`${m.provider}-${m.model}`}>
                    <td
                      className="max-w-[220px] py-2 pr-2"
                      title={`${providerName(m.provider)} · ${m.model}`}
                    >
                      <div className="flex items-center gap-2.5">
                        <ProviderLogo
                          kind={providerKind(m.provider)}
                          name={providerName(m.provider)}
                          size={24}
                        />
                        <span className="truncate font-medium text-fg">{shortModelName(m.model)}</span>
                      </div>
                    </td>
                    <td className="px-2 py-2 text-right whitespace-nowrap text-fg-2 num">
                      {m.ttft_p50_ms == null ? "—" : formatMs(m.ttft_p50_ms)}
                    </td>
                    <td className="px-2 py-2 text-right whitespace-nowrap text-fg-2 num">
                      {m.tokens_per_s == null ? "—" : Math.round(m.tokens_per_s)}
                    </td>
                    <td
                      className={`py-2 pl-2 text-right font-semibold whitespace-nowrap num ${
                        m.success_rate >= 0.95 ? "text-ok" : m.success_rate >= 0.8 ? "text-warn" : "text-bad"
                      }`}
                    >
                      {formatPercent(m.success_rate)}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </section>
      </div>
    </Page>
  );
}

function UsageKpi({
  label,
  value,
  delta,
  deltaSuffix = "%",
}: {
  label: string;
  value: string;
  delta?: number | null;
  deltaSuffix?: string;
}) {
  const showDelta = delta !== undefined && delta !== null;
  const good = (delta ?? 0) >= 0;
  return (
    <div className="panel flex flex-col justify-start gap-2 rounded-[18px] p-3.5 sm:justify-between sm:gap-2.5 sm:rounded-[22px] sm:p-5">
      <p className="text-xs text-fg-2 sm:text-[13px]">{label}</p>
      <div className="flex flex-col items-start gap-1 sm:flex-row sm:items-end sm:justify-between sm:gap-2">
        <p className="text-[22px] leading-none font-semibold tracking-[-0.025em] text-fg sm:text-[30px] num">
          {value}
        </p>
        {showDelta && (
          <span
            className={`inline-flex items-center gap-1 text-xs font-semibold num sm:h-6 sm:rounded-full sm:px-2 ${
              good ? "text-ok sm:bg-ok/12" : "text-bad sm:bg-bad/12"
            }`}
          >
            {good ? <TrendingUp size={12} /> : <TrendingDown size={12} />}
            {good ? `+${delta}${deltaSuffix}` : `${delta}${deltaSuffix}`}
          </span>
        )}
      </div>
    </div>
  );
}

function PanelEmpty({ children }: { children: string }) {
  return (
    <div className="mt-3 rounded-xl border border-dashed border-line-2 px-4 py-6 text-center text-[12px] text-fg-3">
      {children}
    </div>
  );
}
