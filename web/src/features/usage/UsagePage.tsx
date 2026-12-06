import { useQuery } from "@tanstack/react-query";
import { ChartSpline } from "lucide-react";
import { useState } from "react";
import type { UsageDay } from "../../lib/api";
import { formatMs, kindColor, kindLabel } from "../../lib/entities";
import { compact, exact, formatDay, formatPercent, safeShare } from "../../lib/observe";
import { providersQuery, usageQuery } from "../../lib/queries";
import { Heatmap } from "../../ui/Chart";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { Segmented } from "../../ui/Segmented";
import { Stat } from "../../ui/Stat";
import { Empty, ErrorState, Skeleton } from "../../ui/States";

const SERIES = [
  { key: "tokens_in", label: "In", color: "#7aa2ff" },
  { key: "tokens_out", label: "Out", color: "#2dd4bf" },
  { key: "tokens_cached", label: "Cached", color: "#f472b6" },
  { key: "tokens_reasoning", label: "Reasoning", color: "#a78bfa" },
] as const;

type Days = 7 | 30 | 112;

const dayTotal = (d: UsageDay) => d.tokens_in + d.tokens_out + d.tokens_cached + d.tokens_reasoning;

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
              className="h-[38px] rounded-xl border border-line bg-panel px-3 text-[13px] text-fg-2 focus:border-lime/50 focus:outline-none"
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

  const tokens =
    u.totals.tokens_in + u.totals.tokens_out + u.totals.tokens_cached + u.totals.tokens_reasoning;
  const successRate = Math.max(0, 1 - u.totals.error_rate);
  const trend = u.daily.slice(-30);
  const trendMax = Math.max(1, ...trend.map(dayTotal));
  const shareTotal = u.by_provider.reduce((s, p) => s + p.tokens, 0);
  const shareByTokens = shareTotal > 0;
  const shareSum = shareByTokens ? shareTotal : u.by_provider.reduce((s, p) => s + p.requests, 0);
  const rangeLabel = days === 112 ? "16 weeks" : `${days} days`;

  const heatmapDays = heatmap.data?.daily ?? u.daily;

  return (
    <Page>
      {header}

      <div className="grid grid-cols-2 gap-3.5 lg:grid-cols-4">
        <Stat
          label="Tokens"
          value={compact(tokens)}
          hint={`${compact(u.totals.tokens_in)} in · ${compact(u.totals.tokens_out)} out`}
        />
        <Stat label="Requests" value={exact(u.totals.requests)} hint={`Last ${rangeLabel}`} />
        <Stat
          label="Success rate"
          value={formatPercent(successRate)}
          tone={successRate < 0.9 ? "bad" : successRate < 0.96 ? "warn" : "ok"}
          hint={`${formatPercent(u.totals.error_rate)} failed`}
        />
        <Stat
          label="TTFT p50"
          value={u.totals.ttft_p50_ms == null ? "—" : formatMs(u.totals.ttft_p50_ms)}
          hint="Median first token"
        />
      </div>

      <div className="mt-4 grid items-start gap-4 xl:grid-cols-[minmax(0,1fr)_372px]">
        <section className="panel p-5 sm:p-[22px]" aria-labelledby="heatmap-title">
          <div className="mb-4 flex flex-wrap items-end justify-between gap-3">
            <div>
              <h2 id="heatmap-title" className="text-[15px] font-semibold">
                Tokens per day
              </h2>
              <p className="mt-0.5 text-xs text-fg-3">
                {heatmapDays.length > 0
                  ? `${formatDay(heatmapDays[0]?.day ?? "")} — ${formatDay(heatmapDays.at(-1)?.day ?? "")}`
                  : "Last 16 weeks"}
              </p>
            </div>
          </div>
          <Heatmap
            days={heatmapDays.map((d) => ({ day: d.day, value: dayTotal(d) }))}
            format={(n) => `${exact(n)} tokens`}
          />
        </section>

        <section className="panel p-5 sm:p-[22px]" aria-labelledby="share-title">
          <h2 id="share-title" className="text-[15px] font-semibold">
            By provider
          </h2>
          <p className="mt-0.5 text-xs text-fg-3">
            {shareByTokens ? `${compact(tokens)} tokens · ${rangeLabel}` : `By requests · ${rangeLabel}`}
          </p>
          {u.by_provider.length === 0 ? (
            <PanelEmpty>No provider breakdown for this range.</PanelEmpty>
          ) : (
            <>
              <div
                className="mt-4 flex h-2.5 w-full gap-0.5 overflow-hidden rounded-full bg-panel-2"
                role="img"
                aria-label="Provider share"
              >
                {u.by_provider.map((p) => (
                  <div
                    key={p.provider}
                    className="h-full rounded-xs"
                    style={{
                      width: `${safeShare(shareByTokens ? p.tokens : p.requests, shareSum)}%`,
                      background: kindColor(p.provider),
                    }}
                    title={`${p.provider}: ${formatPercent(
                      shareSum > 0 ? (shareByTokens ? p.tokens : p.requests) / shareSum : 0,
                    )}`}
                  />
                ))}
              </div>
              <ul className="mt-4 flex flex-col">
                {u.by_provider.map((p) => (
                  <li
                    key={p.provider}
                    className="flex items-center gap-2.5 border-t border-line py-2.5 text-[13px] first:border-t-0"
                  >
                    <ProviderLogo kind={p.provider} name={kindLabel(p.provider)} size={26} />
                    <span className="min-w-0 flex-1 truncate font-medium text-fg">
                      {kindLabel(p.provider)}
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

      <div className="mt-4 grid items-start gap-4 xl:grid-cols-[minmax(0,1fr)_440px]">
        <section className="panel hidden p-5 sm:p-[22px] md:block" aria-labelledby="trend-title">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div>
              <h2 id="trend-title" className="text-[15px] font-semibold">
                Daily tokens
              </h2>
              <p className="mt-0.5 text-xs text-fg-3">Stacked token types · last {trend.length} days</p>
            </div>
            <div className="flex flex-wrap items-center gap-3 text-[11px] text-fg-3">
              {SERIES.map((s) => (
                <span key={s.key} className="inline-flex items-center gap-1.5">
                  <span aria-hidden className="size-2 rounded-xs" style={{ background: s.color }} />
                  {s.label}
                </span>
              ))}
            </div>
          </div>

          <div className="mt-5 flex items-stretch gap-3">
            <div className="flex flex-col justify-between text-[10.5px] text-fg-3 num">
              <span>{compact(trendMax)}</span>
              {trendMax > 1 && <span>{compact(Math.round(trendMax / 2))}</span>}
              <span>0</span>
            </div>
            <div className="flex-1">
              <div
                className="flex h-[170px] items-end gap-[3px] border-b border-line"
                role="img"
                aria-label="Daily token trend"
              >
                {trend.map((d) => {
                  const total = dayTotal(d);
                  return (
                    <div
                      key={d.day}
                      className="flex h-full flex-1 flex-col-reverse justify-start gap-px"
                      title={`${formatDay(d.day)}: ${exact(total)} tokens (${SERIES.map(
                        (s) => `${s.label} ${exact(d[s.key])}`,
                      ).join(", ")})`}
                    >
                      {SERIES.map((s) => (
                        <div
                          key={s.key}
                          className="rounded-t-[2px]"
                          style={{
                            height: `${(d[s.key] / trendMax) * 100}%`,
                            background: s.color,
                            minHeight: d[s.key] > 0 ? 1 : 0,
                          }}
                        />
                      ))}
                    </div>
                  );
                })}
              </div>
              {trend.length > 0 && (
                <div className="mt-2 flex items-center justify-between text-[11px] text-fg-3 num">
                  <span>{formatDay(trend[0]?.day ?? "")}</span>
                  <span>{formatDay(trend[Math.floor(trend.length / 2)]?.day ?? "")}</span>
                  <span>{formatDay(trend.at(-1)?.day ?? "")}</span>
                </div>
              )}
            </div>
          </div>
        </section>

        <section className="panel hidden overflow-hidden md:block" aria-labelledby="models-title">
          <div className="p-5 pb-3">
            <h2 id="models-title" className="text-[15px] font-semibold">
              Per model
            </h2>
            <p className="mt-0.5 text-xs text-fg-3">Speed and reliability · {rangeLabel}</p>
          </div>
          <div className="overflow-x-auto">
            <table className="w-full text-left text-[12.5px]">
              <thead>
                <tr className="border-y border-line text-[11px] text-fg-3">
                  <th className="px-5 py-2 font-medium">Model</th>
                  <th className="px-2.5 py-2 text-right font-medium">TTFT</th>
                  <th className="px-2.5 py-2 text-right font-medium">tok/s</th>
                  <th className="px-5 py-2 text-right font-medium">Success</th>
                </tr>
              </thead>
              <tbody>
                {u.by_model.slice(0, 10).map((m) => (
                  <tr key={`${m.provider}-${m.model}`} className="border-b border-line/70 last:border-b-0">
                    <td className="max-w-[200px] px-5 py-2.5" title={`${m.provider} · ${m.model}`}>
                      <div className="flex items-center gap-2">
                        <ProviderLogo kind={m.provider} name={kindLabel(m.provider)} size={22} />
                        <span className="truncate font-medium text-fg">{m.model}</span>
                      </div>
                    </td>
                    <td className="px-2.5 py-2.5 text-right text-fg-2 num">
                      {m.ttft_p50_ms == null ? "—" : formatMs(m.ttft_p50_ms)}
                    </td>
                    <td className="px-2.5 py-2.5 text-right text-fg-2 num">
                      {m.tokens_per_s == null ? "—" : Math.round(m.tokens_per_s * 10) / 10}
                    </td>
                    <td
                      className={`px-5 py-2.5 text-right font-medium num ${
                        m.success_rate >= 0.95 ? "text-ok" : "text-warn"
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

function PanelEmpty({ children }: { children: string }) {
  return (
    <div className="mt-3 rounded-xl border border-dashed border-line-2 px-4 py-6 text-center text-[12px] text-fg-3">
      {children}
    </div>
  );
}
