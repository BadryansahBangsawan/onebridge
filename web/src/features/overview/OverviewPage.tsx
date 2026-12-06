import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Activity, ChevronRight, KeyRound, Radio, Server } from "lucide-react";
import type { ReactNode } from "react";
import { formatMs, HEALTH_LABEL, HEALTH_TONE } from "../../lib/entities";
import { formatAgo } from "../../lib/format";
import { compact, exact, formatClock, formatPercent } from "../../lib/observe";
import { overviewQuery } from "../../lib/queries";
import { AreaChart } from "../../ui/Chart";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { Pill } from "../../ui/Pill";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { Stat } from "../../ui/Stat";
import { Empty, ErrorState, Skeleton } from "../../ui/States";
import { CopyEndpoint } from "../shell/CopyEndpoint";
import { LiveBadge } from "../shell/LiveBadge";
import { AttentionCard } from "./AttentionCard";
import { isQuiet, lastMinutes } from "./derive";

export function OverviewPage() {
  const overview = useQuery(overviewQuery);
  const o = overview.data;

  const header = <PageHeader title="Overview" badge={<LiveBadge />} actions={<CopyEndpoint />} />;

  if (overview.isPending) {
    return (
      <Page>
        {header}
        <div className="grid grid-cols-2 gap-3.5 lg:grid-cols-4" role="status" aria-label="Loading overview">
          {["requests", "tokens", "errors", "ttft"].map((k) => (
            <Skeleton key={k} className="h-[112px]" />
          ))}
        </div>
        <div className="mt-3.5 grid gap-3.5 xl:grid-cols-[minmax(0,1fr)_380px]">
          <Skeleton className="h-[320px]" />
          <Skeleton className="h-[320px]" />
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

  const minutes = lastMinutes(o.per_minute, Date.now());
  const errors = minutes.reduce((sum, m) => sum + m.errors, 0);
  const errorTone = o.today.error_rate >= 0.1 ? "bad" : o.today.error_rate > 0 ? "warn" : "ok";

  return (
    <Page>
      {header}

      <div className="grid grid-cols-2 gap-3.5 lg:grid-cols-4">
        <Stat label="Requests today" value={exact(o.today.requests)} hint="Since local midnight" />
        <Stat
          label="Tokens today"
          value={compact(o.today.tokens)}
          hint={o.today.tokens >= 1000 ? exact(o.today.tokens) : "In + out + reasoning"}
        />
        <Stat
          label="Error rate today"
          value={formatPercent(o.today.error_rate)}
          tone={o.today.error_rate > 0 ? errorTone : "ok"}
          hint={o.today.error_rate > 0 ? "Check Logs for the failing requests" : "No failed requests"}
        />
        <Stat
          label="TTFT p50 today"
          value={o.today.ttft_p50_ms == null ? "—" : formatMs(o.today.ttft_p50_ms)}
          hint="Time to first token"
        />
      </div>

      <div className="mt-3.5 grid items-start gap-3.5 xl:grid-cols-[minmax(0,1fr)_380px]">
        <section className="panel p-5" aria-labelledby="traffic-title">
          <div className="mb-4 flex items-start justify-between gap-3">
            <div>
              <h2 id="traffic-title" className="text-[15px] font-semibold">
                Requests
              </h2>
              <p className="mt-0.5 text-xs text-fg-3">Last 60 minutes</p>
            </div>
            <Pill tone={errors > 0 ? "bad" : "neutral"} dot={errors > 0}>
              {errors > 0 ? `${exact(errors)} errors` : "No errors"}
            </Pill>
          </div>
          {minutes.every((m) => m.requests === 0) ? (
            <div className="grid h-[220px] place-items-center rounded-xl border border-dashed border-line-2 text-[13px] text-fg-3">
              No requests in the last hour
            </div>
          ) : (
            <AreaChart
              name="Requests"
              values={minutes.map((m) => m.requests)}
              labelFor={(i) => formatClock(minutes[i]?.minute_ms ?? 0)}
              format={exact}
            />
          )}
        </section>

        <AttentionCard attention={o.attention} />
      </div>

      <div className="mt-3.5 grid items-start gap-3.5 xl:grid-cols-2">
        <section className="panel p-5" aria-labelledby="providers-title">
          <PanelTitle id="providers-title" icon={<Server size={15} />} title="Providers" to="/providers" />
          {o.providers.length === 0 ? (
            <PanelEmpty>No providers registered on this host yet.</PanelEmpty>
          ) : (
            <ul className="mt-3 flex flex-col">
              {o.providers.map((p) => (
                <li
                  key={p.id}
                  className="flex items-center gap-3 border-t border-line py-2.5 first:border-t-0 first:pt-1"
                >
                  <ProviderLogo kind={p.id} name={p.display} size={28} />
                  <span className="min-w-0 flex-1 truncate text-[13px] font-medium">{p.display}</span>
                  <span className="hidden text-[11px] text-fg-3 sm:block num">
                    {p.accounts_ready}/{p.accounts_total} ready
                  </span>
                  <Pill tone={HEALTH_TONE[p.health]}>{HEALTH_LABEL[p.health]}</Pill>
                </li>
              ))}
            </ul>
          )}
        </section>

        <section className="panel p-5" aria-labelledby="activity-title">
          <div className="flex items-center justify-between gap-3">
            <h2 id="activity-title" className="flex items-center gap-2 text-[15px] font-semibold">
              <Activity size={15} className="text-fg-3" />
              Activity
            </h2>
            <span className="text-[11px] text-fg-3">Last 20 events</span>
          </div>
          {o.activity.length === 0 ? (
            <PanelEmpty>
              Nothing has happened yet. Account changes, health checks and backups show up here.
            </PanelEmpty>
          ) : (
            <ol className="mt-3 flex flex-col">
              {o.activity.map((e) => (
                <li
                  key={`${e.ts_ms}-${e.kind}-${e.message}`}
                  className="flex gap-3 border-t border-line py-2.5 first:border-t-0 first:pt-1"
                >
                  <span
                    aria-hidden
                    className={`mt-1.5 size-1.5 shrink-0 rounded-full ${
                      e.level === "error" ? "bg-bad" : e.level === "warn" ? "bg-warn" : "bg-fg-3"
                    }`}
                  />
                  <div className="min-w-0 flex-1">
                    <p className="text-[13px] leading-snug">{e.message}</p>
                    <p className="mt-0.5 text-[11px] text-fg-3">
                      {e.provider ? `${e.provider} · ` : ""}
                      {formatAgo(e.ts_ms)}
                    </p>
                  </div>
                </li>
              ))}
            </ol>
          )}
        </section>
      </div>
    </Page>
  );
}

function PanelTitle({
  id,
  icon,
  title,
  to,
}: {
  id: string;
  icon: ReactNode;
  title: string;
  to: "/providers" | "/accounts";
}) {
  return (
    <div className="flex items-center justify-between gap-3">
      <h2 id={id} className="flex items-center gap-2 text-[15px] font-semibold">
        <span className="text-fg-3">{icon}</span>
        {title}
      </h2>
      <Link to={to} className="inline-flex items-center gap-0.5 text-[12px] text-fg-3 hover:text-fg">
        View all
        <ChevronRight size={13} />
      </Link>
    </div>
  );
}

export function PanelEmpty({ children }: { children: ReactNode }) {
  return (
    <div className="mt-3 rounded-xl border border-dashed border-line-2 px-4 py-6 text-center text-[12px] text-fg-3">
      {children}
    </div>
  );
}
