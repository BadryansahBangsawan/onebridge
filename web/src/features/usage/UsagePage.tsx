import { useQuery } from "@tanstack/react-query";
import { ChartSpline, KeyRound, TrendingDown, TrendingUp } from "lucide-react";
import { useMemo, useState } from "react";
import type { UsageDay } from "../../lib/api";
import { formatMs, kindColor, kindLabel } from "../../lib/entities";
import { compact, exact, formatDay, formatPercent, safeShare, totalTokens } from "../../lib/observe";
import { keysQuery, providersQuery } from "../../lib/queries";
import { useProviderProfiles } from "../../lib/useProviderProfile";
import { Heatmap, HeatmapLegend } from "../../ui/Chart";
import {
  CountUp,
  easeOutExpo,
  motion,
  Reveal,
  Stagger,
  StaggerItem,
  useReducedMotion,
} from "../../ui/motion";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { Segmented } from "../../ui/Segmented";
import { Empty, ErrorState, Skeleton } from "../../ui/States";
import { shortModelName } from "../logs/RequestTable";
import { type UsageDailyByProvider, type UsagePerformanceModel, v3UsageQuery } from "./api";

const TOKEN_SERIES = [
  { key: "tokens_in", label: "In", color: "#7aa2ff" },
  { key: "tokens_out", label: "Out", color: "#2dd4bf" },
  { key: "tokens_cached", label: "Cached", color: "#f472b6" },
  { key: "tokens_reasoning", label: "Reasoning", color: "#a78bfa" },
] as const;

type RangeDays = 7 | 30 | 90;
type PerfTab = "model" | "key";

const dayTotal = (d: UsageDay) =>
  totalTokens({
    in: d.tokens_in,
    out: d.tokens_out,
    cached: d.tokens_cached,
    reasoning: d.tokens_reasoning,
  });

function pctDelta(current: number, previous: number | null | undefined): number | null {
  if (previous == null || !Number.isFinite(previous) || previous <= 0) return null;
  return Math.round(((current - previous) / previous) * 100);
}

function ppDelta(current: number, previous: number | null | undefined): number | null {
  if (previous == null || !Number.isFinite(previous)) return null;
  return Math.round((current - previous) * 1000) / 10;
}

function msDelta(current: number | null | undefined, previous: number | null | undefined): number | null {
  if (current == null || previous == null || !Number.isFinite(current) || !Number.isFinite(previous)) {
    return null;
  }
  return Math.round(current - previous);
}

function formatMsDelta(deltaMs: number): string {
  const sign = deltaMs > 0 ? "+" : "-";
  const abs = Math.abs(deltaMs);
  if (abs >= 1000) return `${sign}${(abs / 1000).toFixed(2)}s`;
  if (abs >= 100) return `${sign}${(abs / 1000).toFixed(2)}s`;
  return `${sign}${abs}ms`;
}

function formatSuccessPct(rate: number): string {
  if (!Number.isFinite(rate)) return "—";
  const pct = rate * 100;
  if (pct <= 0) return "0%";
  if (pct >= 100) return "100%";
  return `${Math.round(pct * 10) / 10}%`;
}

/** Pad daily heatmap series to a contiguous 16-week Monday-aligned calendar grid. */
function padHeatmapDays(
  days: { day: string; value: number }[],
  weeks = 16,
): { day: string; value: number }[] {
  const targetLen = weeks * 7;
  const byDay = new Map(days.map((d) => [d.day, d.value]));
  const lastRaw = days.at(-1)?.day;
  const endDate = lastRaw ? new Date(`${lastRaw}T00:00:00Z`) : new Date();
  if (Number.isNaN(endDate.getTime())) return days;
  const endUtc = Date.UTC(endDate.getUTCFullYear(), endDate.getUTCMonth(), endDate.getUTCDate());
  const startRaw = endUtc - (targetLen - 1) * 86_400_000;
  const startDayOfWeek = (new Date(startRaw).getUTCDay() + 6) % 7;
  const startUtc = startRaw - startDayOfWeek * 86_400_000;
  const totalDays = Math.max(targetLen, Math.floor((endUtc - startUtc) / 86_400_000) + 1);
  const out: { day: string; value: number }[] = [];
  for (let i = 0; i < totalDays; i++) {
    const key = new Date(startUtc + i * 86_400_000).toISOString().slice(0, 10);
    out.push({ day: key, value: byDay.get(key) ?? 0 });
  }
  return out;
}

export function UsagePage() {
  const [days, setDays] = useState<RangeDays>(30);
  const [provider, setProvider] = useState("");
  const [keyId, setKeyId] = useState("");
  const [perfTab, setPerfTab] = useState<PerfTab>("model");
  const [hoveredDay, setHoveredDay] = useState<string | null>(null);
  const [activeBar, setActiveBar] = useState<number | null>(null);
  const reduceMotion = useReducedMotion();

  const usage = useQuery(v3UsageQuery(days, provider || undefined, keyId || undefined));
  const heatmap = useQuery(v3UsageQuery(112, provider || undefined, keyId || undefined));
  const providers = useQuery(providersQuery);
  const keys = useQuery(keysQuery);
  const profileFor = useProviderProfiles();

  const keyOptions = useMemo(() => (keys.data ?? []).filter((k) => k.revoked_at_ms === null), [keys.data]);

  const header = (
    <PageHeader
      title="Usage"
      actions={
        <>
          <Segmented
            ariaLabel="Usage timeframe"
            value={String(days)}
            onChange={(v) => setDays(Number(v) as RangeDays)}
            options={[
              { value: "7", label: "7d" },
              { value: "30", label: "30d" },
              { value: "90", label: "90d" },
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
          <label className="hidden items-center gap-2 text-xs text-fg-3 md:flex">
            <span className="sr-only">API key</span>
            <select
              aria-label="Filter by API key"
              value={keyId}
              onChange={(e) => setKeyId(e.target.value)}
              className="h-[38px] rounded-xl border border-line bg-panel pl-3 pr-8 text-[13px] text-fg-2 focus:border-lime/50 focus:outline-none"
            >
              <option value="">All API keys</option>
              {keyOptions.map((k) => (
                <option key={k.id} value={k.id}>
                  {k.name}
                </option>
              ))}
            </select>
          </label>
        </>
      }
    />
  );

  const mobileFilters = (
    <div className="mb-3 grid grid-cols-2 gap-2 md:hidden">
      <label className="flex items-center gap-2 text-xs text-fg-3 sm:hidden">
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
      <label className="flex items-center gap-2 text-xs text-fg-3">
        <span className="sr-only">API key</span>
        <select
          aria-label="Filter by API key (mobile)"
          value={keyId}
          onChange={(e) => setKeyId(e.target.value)}
          className="h-[36px] w-full rounded-xl border border-line bg-panel pl-3 pr-8 text-[13px] text-fg-2 focus:border-lime/50 focus:outline-none"
        >
          <option value="">All API keys</option>
          {keyOptions.map((k) => (
            <option key={k.id} value={k.id}>
              {k.name}
            </option>
          ))}
        </select>
      </label>
    </div>
  );

  if (usage.isPending) {
    return (
      <Page>
        {header}
        {mobileFilters}
        <div className="grid grid-cols-2 gap-3.5 lg:grid-cols-4" role="status" aria-label="Loading usage">
          {["tokens", "requests", "success", "ttft"].map((k) => (
            <Skeleton key={k} className="h-[112px]" />
          ))}
        </div>
        <div className="mt-4 grid grid-cols-1 gap-4 xl:grid-cols-[minmax(0,1fr)_372px]">
          <Skeleton className="h-[240px]" />
          <Skeleton className="h-[240px]" />
        </div>
        <div className="mt-4 grid grid-cols-1 gap-4 xl:grid-cols-[minmax(0,1fr)_440px]">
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
        {mobileFilters}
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
        {mobileFilters}
        <section className="panel">
          <Empty icon={<ChartSpline size={20} />} title="No usage yet">
            {provider || keyId
              ? `No requests matched these filters in the last ${days} days.`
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
  const errorCount = Math.round(u.totals.requests * u.totals.error_rate);
  const reqPerDay = Math.round(u.totals.requests / Math.max(1, days));
  const rangeLabel = `${days} days`;

  // Real period-over-period deltas from `previous` (hidden when server omits `previous`)
  const prev = u.previous ?? null;
  const tokensDelta = prev ? pctDelta(tokens, prev.tokens) : null;
  const reqDelta = prev ? pctDelta(u.totals.requests, prev.requests) : null;
  const successDelta = prev ? ppDelta(successRate, prev.success_rate) : null;
  const ttftDelta = prev ? msDelta(u.totals.ttft_p50_ms, prev.ttft_p50_ms) : null;

  const shareTotal = u.by_provider.reduce((s, p) => s + p.tokens, 0);
  const shareByTokens = shareTotal > 0;
  const shareSum = shareByTokens ? shareTotal : u.by_provider.reduce((s, p) => s + p.requests, 0);
  const shareValue = (p: { tokens: number; requests: number }) => (shareByTokens ? p.tokens : p.requests);
  // Largest first, so the bar opens with its main segment and the list reads the same way.
  const shareRows = [...u.by_provider].sort((a, b) => shareValue(b) - shareValue(a));
  const shareLabel = (value: number) => {
    const rate = shareSum > 0 ? value / shareSum : 0;
    return value > 0 && rate < 0.01 ? "<1%" : formatPercent(rate);
  };

  const heatmapDays = padHeatmapDays(
    (heatmap.data?.daily ?? u.daily).map((d) => ({ day: d.day, value: dayTotal(d) })),
    16,
  );

  // Stacked Daily tokens: prefer v3 `daily_by_provider`, fallback to `u.daily` In/Out/Cached/Reasoning
  const hasDailyByProvider = Array.isArray(u.daily_by_provider) && u.daily_by_provider.length > 0;

  const providerStack = (() => {
    if (!hasDailyByProvider) return null;
    const rows = u.daily_by_provider as UsageDailyByProvider[];
    const totalsByProvider = new Map<string, number>();
    const dayMap = new Map<string, Map<string, number>>();
    for (const d of u.daily) {
      dayMap.set(d.day, new Map());
    }
    for (const item of rows) {
      totalsByProvider.set(item.provider, (totalsByProvider.get(item.provider) ?? 0) + item.tokens);
      const bucket = dayMap.get(item.day) ?? new Map<string, number>();
      bucket.set(item.provider, (bucket.get(item.provider) ?? 0) + item.tokens);
      dayMap.set(item.day, bucket);
    }
    const orderedProviders = [...totalsByProvider.entries()].sort((a, b) => b[1] - a[1]).map(([id]) => id);
    const orderedDays = [...dayMap.keys()].sort().slice(-30);
    const series = orderedDays.map((day) => {
      const bucket = dayMap.get(day) ?? new Map<string, number>();
      const segments = orderedProviders
        .map((p) => ({ provider: p, tokens: bucket.get(p) ?? 0 }))
        .filter((seg) => seg.tokens > 0);
      const total = segments.reduce((sum, seg) => sum + seg.tokens, 0);
      return { day, total, segments };
    });
    const max = Math.max(1, ...series.map((s) => s.total));
    return { providers: orderedProviders, series, max };
  })();

  const fallbackTrend = u.daily.slice(-30);
  const fallbackMax = Math.max(1, ...fallbackTrend.map(dayTotal));
  const chartDays = providerStack ? providerStack.series.map((s) => s.day) : fallbackTrend.map((d) => d.day);
  const chartMax = providerStack ? providerStack.max : fallbackMax;
  const barCount = chartDays.length;
  // The text a bar shows on hover, reused by the caption a keyboard reader or a tap reads.
  const barText = (index: number): string => {
    if (providerStack) {
      const d = providerStack.series[index];
      if (!d) return "";
      return `${formatDay(d.day)}: ${exact(d.total)} tokens (${d.segments
        .map((seg) => `${providerName(seg.provider)} ${exact(seg.tokens)}`)
        .join(", ")})`;
    }
    const d = fallbackTrend[index];
    if (!d) return "";
    return `${formatDay(d.day)}: ${exact(dayTotal(d))} tokens (${TOKEN_SERIES.map(
      (s) => `${s.label} ${exact(d[s.key])}`,
    ).join(", ")})`;
  };

  const xTicks = (
    chartDays.length >= 5
      ? [
          chartDays[0],
          chartDays[Math.floor(chartDays.length * 0.25)],
          chartDays[Math.floor(chartDays.length * 0.5)],
          chartDays[Math.floor(chartDays.length * 0.75)],
          chartDays.at(-1),
        ].filter((d): d is string => Boolean(d))
      : chartDays
  )
    .filter((d, i, arr) => arr.indexOf(d) === i)
    .map((day) => ({ day, label: formatDay(day) }));

  // Performance rows: prefer v3 `performance.by_model` / `performance.by_key`, fallback to `u.by_model`
  const modelPerfRows: UsagePerformanceModel[] = u.performance?.by_model
    ? u.performance.by_model
    : u.by_model.map((m) => ({
        provider: m.provider,
        model: m.model,
        requests: m.requests,
        success_rate: m.success_rate,
        ttft_p50_ms: m.ttft_p50_ms,
        tok_s: m.tokens_per_s,
      }));
  const hasByKey = u.performance?.by_key !== undefined;
  const activePerfTab: PerfTab = hasByKey ? perfTab : "model";
  const keyPerfRows = u.performance?.by_key ?? [];
  const detailCapped = u.detail_days != null && u.detail_days < days;

  return (
    <Page>
      {header}
      {mobileFilters}

      <Stagger className="grid grid-cols-2 gap-2.5 sm:gap-4 lg:grid-cols-4">
        <StaggerItem>
          <UsageKpi
            label="Tokens"
            value={<CountUp value={tokens} format={compact} />}
            delta={
              tokensDelta != null
                ? { text: `${tokensDelta >= 0 ? "+" : ""}${tokensDelta}%`, good: tokensDelta >= 0 }
                : null
            }
            subtext={`${rangeLabel} · excl. cached`}
          />
        </StaggerItem>
        <StaggerItem>
          <UsageKpi
            label="Requests"
            value={<CountUp value={u.totals.requests} format={exact} />}
            delta={
              reqDelta != null
                ? { text: `${reqDelta >= 0 ? "+" : ""}${reqDelta}%`, good: reqDelta >= 0 }
                : null
            }
            subtext={`${exact(reqPerDay)} / day avg`}
          />
        </StaggerItem>
        <StaggerItem>
          <UsageKpi
            label="Success rate"
            value={<CountUp value={successRate} format={formatSuccessPct} />}
            delta={
              successDelta != null
                ? { text: `${successDelta >= 0 ? "+" : ""}${successDelta}%`, good: successDelta >= 0 }
                : null
            }
            subtext={`${exact(errorCount)} ${errorCount === 1 ? "error" : "errors"}`}
          />
        </StaggerItem>
        <StaggerItem>
          <UsageKpi
            label="TTFT p50"
            value={u.totals.ttft_p50_ms == null ? "—" : formatMs(u.totals.ttft_p50_ms)}
            delta={ttftDelta != null ? { text: formatMsDelta(ttftDelta), good: ttftDelta <= 0 } : null}
            subtext={
              ttftDelta != null
                ? ttftDelta <= 0
                  ? `Faster than prev ${days}d`
                  : `Slower than prev ${days}d`
                : detailCapped
                  ? `Last ${u.detail_days}d detail`
                  : `Median first token`
            }
          />
        </StaggerItem>
      </Stagger>

      <Reveal
        delay={0.05}
        className="mt-4 grid grid-cols-1 items-stretch gap-4 xl:grid-cols-[minmax(0,1fr)_372px]"
      >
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
            days={heatmapDays}
            format={(n) => `${exact(n)} tokens`}
            showLegend={false}
            label="Tokens per day"
          />
        </section>

        <section className="panel flex h-full flex-col p-4 sm:p-[22px]" aria-labelledby="share-title">
          <div className="flex items-baseline justify-between gap-2">
            <h2 id="share-title" className="text-[15px] font-semibold sm:text-base">
              By provider
            </h2>
            <p className="text-xs text-fg-3 num">
              {shareByTokens ? `${compact(tokens)} tokens · ${rangeLabel}` : `By requests · ${rangeLabel}`}
            </p>
          </div>
          {u.by_provider.length === 0 ? (
            <PanelEmpty>No provider breakdown for this range.</PanelEmpty>
          ) : (
            <>
              <div
                className="mt-3.5 flex h-2 w-full gap-[3px] sm:mt-4 sm:h-2.5"
                role="img"
                aria-label="Provider share"
              >
                {shareRows
                  .filter((p) => shareValue(p) > 0)
                  .map((p) => {
                    const pct = safeShare(shareValue(p), shareSum);
                    return (
                      <motion.div
                        key={p.provider}
                        initial={reduceMotion ? false : { scaleX: 0 }}
                        animate={{ scaleX: 1 }}
                        transition={{ duration: 0.55, ease: easeOutExpo }}
                        className="h-full origin-left rounded-[5px]"
                        style={{
                          width: `${pct}%`,
                          minWidth: 6,
                          background: kindColor(providerKind(p.provider)),
                        }}
                        title={`${providerName(p.provider)}: ${shareLabel(shareValue(p))}`}
                      />
                    );
                  })}
              </div>
              <ul
                className="mt-3.5 flex flex-col gap-1.5 sm:mt-4 sm:gap-2"
                aria-label="Provider share by provider"
              >
                {shareRows.map((p) => {
                  // Requests refused before any provider served them carry no provider id;
                  // they have no token share, so the row names them and counts the requests.
                  const noProvider = p.provider === "";
                  return (
                    <li key={p.provider} className="flex items-center gap-2.5 py-0.5 text-[13px]">
                      {noProvider ? (
                        <span
                          aria-hidden
                          className="grid size-6 shrink-0 place-items-center rounded-[7px] border border-line bg-panel-2 text-xs text-fg-3"
                        >
                          –
                        </span>
                      ) : (
                        <ProviderLogo
                          kind={providerKind(p.provider)}
                          name={providerName(p.provider)}
                          profile={profileFor(p.provider)}
                          size={24}
                        />
                      )}
                      <span className="min-w-0 flex-1 truncate font-medium text-fg">
                        {noProvider ? "No provider" : providerName(p.provider)}
                      </span>
                      <span className="text-xs text-fg-3 num">
                        {noProvider || !shareByTokens ? `${compact(p.requests)} req` : compact(p.tokens)}
                      </span>
                      {!noProvider && (
                        <span className="w-11 text-right text-xs font-semibold text-fg num">
                          {shareLabel(shareValue(p))}
                        </span>
                      )}
                    </li>
                  );
                })}
              </ul>
            </>
          )}
        </section>
      </Reveal>

      <Reveal
        delay={0.1}
        className="mt-4 grid grid-cols-1 items-stretch gap-4 xl:grid-cols-[minmax(0,1fr)_440px]"
      >
        <section className="panel hidden h-full flex-col p-[22px] md:flex" aria-labelledby="trend-title">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div>
              <h2 id="trend-title" className="text-base font-semibold">
                Daily tokens
              </h2>
              <p className="mt-0.5 text-xs text-fg-3">
                {providerStack
                  ? `Stacked by provider · last ${providerStack.series.length} days`
                  : `Stacked token types · last ${fallbackTrend.length} days`}
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-3.5 text-xs text-fg-2">
              {providerStack
                ? providerStack.providers.map((p) => (
                    <span key={p} className="inline-flex items-center gap-1.5">
                      <span
                        aria-hidden
                        className="size-2 rounded-[2px]"
                        style={{ background: kindColor(providerKind(p)) }}
                      />
                      {providerName(p)}
                    </span>
                  ))
                : TOKEN_SERIES.map((s) => (
                    <span key={s.key} className="inline-flex items-center gap-1.5">
                      <span aria-hidden className="size-2 rounded-[2px]" style={{ background: s.color }} />
                      {s.label}
                    </span>
                  ))}
            </div>
          </div>

          <div className="mt-5 flex flex-1 items-stretch gap-3">
            <div className="flex flex-col justify-between pb-6 text-[11px] text-fg-3 num">
              <span>{compact(chartMax)}</span>
              {chartMax > 3 && <span>{compact(Math.round(chartMax * 0.75))}</span>}
              {chartMax > 1 && <span>{compact(Math.round(chartMax * 0.5))}</span>}
              {chartMax > 3 && <span>{compact(Math.round(chartMax * 0.25))}</span>}
              <span>0</span>
            </div>
            <div className="flex flex-1 flex-col">
              {/* biome-ignore lint/a11y/useSemanticElements: roving-tabindex day bars read by arrow keys and a live caption */}
              <div
                className="flex min-h-[220px] flex-1 items-end gap-[4px]"
                role="group"
                aria-label={providerStack ? "Daily tokens stacked by provider" : "Daily token trend"}
                onKeyDown={(event) => {
                  const step =
                    event.key === "ArrowRight"
                      ? 1
                      : event.key === "ArrowLeft"
                        ? -1
                        : event.key === "Home"
                          ? -Infinity
                          : event.key === "End"
                            ? Infinity
                            : 0;
                  if (step === 0 || barCount === 0) return;
                  event.preventDefault();
                  const current = activeBar ?? (step > 0 ? -1 : barCount);
                  const next = Math.max(0, Math.min(barCount - 1, current + step));
                  setActiveBar(next);
                  // Real roving focus: the day's own button takes the focus, so the browser
                  // announces its label once instead of only a live caption.
                  const nextBar = event.currentTarget.querySelectorAll("button")[next];
                  nextBar?.focus();
                }}
                onBlur={(event) => {
                  if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
                    setActiveBar(null);
                  }
                }}
              >
                {providerStack
                  ? providerStack.series.map((d, idx) => (
                      <motion.button
                        type="button"
                        key={d.day}
                        tabIndex={(activeBar ?? 0) === idx ? 0 : -1}
                        aria-label={barText(idx)}
                        initial={reduceMotion ? false : { scaleY: 0 }}
                        animate={{ scaleY: 1 }}
                        transition={{
                          duration: 0.45,
                          delay: Math.min(idx * 0.015, 0.35),
                          ease: easeOutExpo,
                        }}
                        onMouseEnter={() => setHoveredDay(d.day)}
                        onMouseLeave={() => setHoveredDay((cur) => (cur === d.day ? null : cur))}
                        onClick={() => setActiveBar(idx)}
                        onFocus={() => setActiveBar(idx)}
                        className={`flex h-full flex-1 origin-bottom cursor-pointer flex-col-reverse justify-start gap-[2px] transition-opacity ${
                          hoveredDay && hoveredDay !== d.day ? "opacity-55" : "opacity-100"
                        } ${activeBar === idx ? "rounded-[3px] ring-2 ring-fg-2" : ""}`}
                        title={barText(idx)}
                      >
                        {[...d.segments].reverse().map((seg) => (
                          <div
                            key={seg.provider}
                            className="rounded-[3px]"
                            style={{
                              height: `${(seg.tokens / chartMax) * 100}%`,
                              background: kindColor(providerKind(seg.provider)),
                              opacity: 0.88,
                              minHeight: 3,
                            }}
                          />
                        ))}
                      </motion.button>
                    ))
                  : fallbackTrend.map((d, idx) => {
                      return (
                        <motion.button
                          type="button"
                          key={d.day}
                          tabIndex={(activeBar ?? 0) === idx ? 0 : -1}
                          aria-label={barText(idx)}
                          initial={reduceMotion ? false : { scaleY: 0 }}
                          animate={{ scaleY: 1 }}
                          transition={{
                            duration: 0.45,
                            delay: Math.min(idx * 0.015, 0.35),
                            ease: easeOutExpo,
                          }}
                          onClick={() => setActiveBar(idx)}
                          onFocus={() => setActiveBar(idx)}
                          className={`flex h-full flex-1 origin-bottom cursor-pointer flex-col-reverse justify-start gap-[2px] ${
                            activeBar === idx ? "rounded-[3px] ring-2 ring-fg-2" : ""
                          }`}
                          title={barText(idx)}
                        >
                          {TOKEN_SERIES.map((s) =>
                            d[s.key] > 0 ? (
                              <div
                                key={s.key}
                                className="rounded-[3px]"
                                style={{
                                  height: `${(d[s.key] / chartMax) * 100}%`,
                                  background: s.color,
                                  opacity: 0.85,
                                  minHeight: 3,
                                }}
                              />
                            ) : null,
                          )}
                        </motion.button>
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
              {/* A visual echo of the focused bar's label, which the screen reader already
                  reads from the button itself. */}
              <p className="mt-1.5 min-h-[1rem] text-[11px] text-fg-3 num" aria-hidden="true">
                {activeBar === null ? "" : barText(activeBar)}
              </p>
            </div>
          </div>
        </section>

        <section
          className="panel flex h-full flex-col overflow-hidden p-4 sm:p-[22px]"
          aria-labelledby="perf-title"
        >
          <div className="mb-3 flex items-center justify-between gap-2">
            <div className="min-w-0">
              <h2 id="perf-title" className="text-[15px] font-semibold sm:text-base">
                Performance
              </h2>
              <p className="mt-0.5 text-xs text-fg-3">
                {detailCapped
                  ? `Per-request metrics · last ${u.detail_days}d`
                  : `Speed and reliability · ${rangeLabel}`}
              </p>
            </div>
            {hasByKey && (
              <Segmented
                surface="inset"
                size="sm"
                ariaLabel="Performance breakdown"
                value={activePerfTab}
                onChange={setPerfTab}
                options={[
                  { value: "model", label: "Per model" },
                  { value: "key", label: "By key" },
                ]}
              />
            )}
          </div>

          {activePerfTab === "model" ? (
            modelPerfRows.length === 0 ? (
              <PanelEmpty>No model performance rows for this range.</PanelEmpty>
            ) : (
              <div className="flex flex-col gap-1.5 overflow-x-auto">
                <div className="grid grid-cols-[minmax(0,1fr)_56px_48px_54px] gap-2 px-3 py-1 text-[11px] text-fg-3">
                  <span>Model</span>
                  <span className="text-right">TTFT</span>
                  <span className="text-right">tok/s</span>
                  <span className="text-right">Success</span>
                </div>
                <ul className="flex flex-col gap-1.5">
                  {modelPerfRows.slice(0, 10).map((m) => (
                    <li
                      key={`${m.provider}-${m.model}`}
                      title={`${providerName(m.provider)} · ${m.model} · ${exact(m.requests)} requests`}
                      className="grid grid-cols-[minmax(0,1fr)_56px_48px_54px] items-center gap-2 rounded-[12px] border border-line bg-panel-2/50 px-3 py-2 text-[12.5px]"
                    >
                      <div className="flex min-w-0 items-center gap-2">
                        <ProviderLogo
                          kind={providerKind(m.provider)}
                          name={providerName(m.provider)}
                          profile={profileFor(m.provider)}
                          size={22}
                        />
                        <span className="truncate font-medium text-fg">{shortModelName(m.model)}</span>
                      </div>
                      <span className="text-right whitespace-nowrap text-fg-2 num">
                        {m.ttft_p50_ms == null ? "—" : formatMs(m.ttft_p50_ms)}
                      </span>
                      <span className="text-right whitespace-nowrap text-fg-2 num">
                        {m.tok_s == null ? "—" : Math.round(m.tok_s)}
                      </span>
                      <span
                        className={`text-right font-semibold whitespace-nowrap num ${
                          m.success_rate >= 0.95
                            ? "text-ok"
                            : m.success_rate >= 0.8
                              ? "text-warn"
                              : "text-bad"
                        }`}
                      >
                        {formatSuccessPct(m.success_rate)}
                      </span>
                    </li>
                  ))}
                </ul>
              </div>
            )
          ) : keyPerfRows.length === 0 ? (
            <PanelEmpty>No API key performance rows for this range.</PanelEmpty>
          ) : (
            <div className="flex flex-col gap-1.5 overflow-x-auto">
              <div className="grid grid-cols-[minmax(0,1fr)_56px_48px_54px] gap-2 px-3 py-1 text-[11px] text-fg-3">
                <span>API key</span>
                <span className="text-right">TTFT</span>
                <span className="text-right">tok/s</span>
                <span className="text-right">Success</span>
              </div>
              <ul className="flex flex-col gap-1.5">
                {keyPerfRows.slice(0, 10).map((k) => (
                  <li
                    key={k.key_id}
                    title={`${k.key_name} · ${exact(k.requests)} requests · ${compact(k.tokens)} tokens`}
                    className="grid grid-cols-[minmax(0,1fr)_56px_48px_54px] items-center gap-2 rounded-[12px] border border-line bg-panel-2/50 px-3 py-2 text-[12.5px]"
                  >
                    <div className="flex min-w-0 items-center gap-2">
                      <span className="grid size-[22px] shrink-0 place-items-center rounded-[6px] bg-raise text-lime">
                        <KeyRound size={11} />
                      </span>
                      <div className="min-w-0">
                        <p className="truncate font-medium text-fg">{k.key_name}</p>
                        <p className="truncate text-[10.5px] text-fg-3 num">
                          {compact(k.requests)} req · {compact(k.tokens)} tok
                        </p>
                      </div>
                    </div>
                    <span className="text-right whitespace-nowrap text-fg-2 num">
                      {k.ttft_p50_ms == null ? "—" : formatMs(k.ttft_p50_ms)}
                    </span>
                    <span className="text-right whitespace-nowrap text-fg-2 num">
                      {k.tok_s == null ? "—" : Math.round(k.tok_s)}
                    </span>
                    <span
                      className={`text-right font-semibold whitespace-nowrap num ${
                        k.success_rate >= 0.95 ? "text-ok" : k.success_rate >= 0.8 ? "text-warn" : "text-bad"
                      }`}
                    >
                      {formatSuccessPct(k.success_rate)}
                    </span>
                  </li>
                ))}
              </ul>
            </div>
          )}
        </section>
      </Reveal>
    </Page>
  );
}

function UsageKpi({
  label,
  value,
  delta,
  subtext,
}: {
  label: string;
  value: React.ReactNode;
  delta?: { text: string; good: boolean } | null;
  subtext?: string;
}) {
  return (
    <div className="panel flex h-full flex-col justify-between gap-2.5 rounded-[18px] p-3.5 transition-colors hover:border-line-2 sm:rounded-[22px] sm:p-5">
      <div className="flex items-center justify-between gap-2">
        <p className="text-xs text-fg-2 sm:text-[13px]">{label}</p>
        {delta && (
          <span
            className={`inline-flex h-5 items-center gap-1 rounded-full px-2 text-[11px] font-semibold num ${
              delta.good ? "bg-ok/12 text-ok" : "bg-bad/12 text-bad"
            }`}
          >
            {delta.good ? <TrendingUp size={11} /> : <TrendingDown size={11} />}
            {delta.text}
          </span>
        )}
      </div>
      <div className="flex flex-col items-start justify-between gap-1 sm:flex-row sm:items-end sm:gap-2">
        <p className="text-[22px] leading-none font-semibold tracking-[-0.025em] text-fg sm:text-[30px] num">
          {value}
        </p>
        {subtext && <span className="truncate text-[11px] text-fg-3 num">{subtext}</span>}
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
