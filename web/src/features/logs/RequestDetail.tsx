import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { ArrowRight, Check, Copy, UserRound, X } from "lucide-react";
import { Fragment } from "react";
import type { RequestRow } from "../../lib/api";
import { formatMs, kindLabel } from "../../lib/entities";
import { compact } from "../../lib/observe";
import { Dialog } from "../../ui/Dialog";
import { ErrorState, Skeleton } from "../../ui/States";
import { useCopy } from "../shell/clipboard";
import { logsApi, type RequestPathHop, type V3TimelineEntry, type V3TimelineKind } from "./api";
import { timelineOffset } from "./filters";
import { formatClockSeconds, httpStatusChip, shortModelName } from "./RequestTable";

const TIMELINE_LABEL: Record<V3TimelineKind, string> = {
  received: "Received",
  routed: "Routed",
  attempt: "Routed",
  failover: "Failover",
  first_token: "First token",
  commit: "First token",
  error: "Failed",
  done: "Done",
};

const TIMELINE_DOT: Record<V3TimelineKind, string> = {
  received: "bg-fg-3",
  routed: "bg-fg-2",
  attempt: "bg-[#60a5fa]",
  failover: "bg-[#60a5fa]",
  first_token: "bg-lime",
  commit: "bg-lime",
  error: "bg-warn",
  done: "bg-ok",
};

export function lifecycleSteps(row: RequestRow, timeline: V3TimelineEntry[]) {
  if (timeline.length > 0) {
    return timeline.map((t, i) => {
      const label = TIMELINE_LABEL[t.kind] ?? t.kind;
      const title =
        t.kind === "error" && t.account_name
          ? `${t.account_name} failed`
          : t.kind === "failover" && t.account_name
            ? `Failover to ${t.account_name}`
            : `${label}${t.account_name ? ` · ${t.account_name}` : ""}`;
      const detailParts = [
        t.model ? shortModelName(t.model) : null,
        t.code ? `${t.message} (${t.code})` : t.message,
      ].filter(Boolean);
      const isBadError = t.kind === "error" && (t.code === "auth" || t.code === "server_error");
      return {
        key: `${t.ts_ms}-${t.kind}-${i}`,
        title,
        titleTone: t.kind === "error" ? (isBadError ? "text-bad" : "text-warn") : "text-fg",
        subtitle: detailParts.join(" · "),
        offset: `+${formatMs(timelineOffset(timeline, i))}`,
        dot: isBadError ? "bg-bad" : (TIMELINE_DOT[t.kind] ?? "bg-fg-3"),
      };
    });
  }
  const steps = [
    {
      key: "received",
      title: "Received",
      titleTone: "text-fg",
      subtitle: row.key_name ? `Key ${row.key_name}` : "Request received",
      offset: "+0 ms",
      dot: "bg-fg-3",
    },
    {
      key: "routed",
      title: "Routed",
      titleTone: "text-fg",
      subtitle: [row.provider, row.account_name].filter(Boolean).join(" · ") || shortModelName(row.model),
      // The row records no routing time; only the timeline does.
      offset: "",
      dot: "bg-[#60a5fa]",
    },
  ];
  if (row.ttft_ms != null) {
    steps.push({
      key: "ttft",
      title: "First token",
      titleTone: "text-fg",
      subtitle: "Time to first token",
      offset: `+${formatMs(row.ttft_ms)}`,
      dot: "bg-lime",
    });
  }
  steps.push({
    key: "done",
    title: row.error_code ? "Failed" : "Done",
    titleTone: row.error_code ? "text-bad" : "text-fg",
    subtitle: row.error_code
      ? row.error_code
      : `${compact(row.tokens.in)} in · ${compact(row.tokens.out)} out`,
    offset: `+${formatMs(row.duration_ms)}`,
    dot: row.error_code ? "bg-bad" : "bg-ok",
  });
  return steps;
}

function hopTone(hop: RequestPathHop): string {
  if (hop.outcome === "served") return "border-ok/30 bg-ok/12 text-ok";
  if (hop.outcome === "skipped") return "border-line-2 bg-raise text-fg-3";
  if (hop.code === "auth" || hop.code === "server_error") return "border-bad/30 bg-bad/12 text-bad";
  return "border-warn/30 bg-warn/12 text-warn";
}

function hopLabel(hop: RequestPathHop): string {
  const who = hop.account_name || hop.provider;
  if (hop.outcome === "served") return `${who} · 200`;
  if (hop.outcome === "skipped") return `${who} · skipped`;
  return hop.code ? `${who} · ${hop.code}` : `${who} · failed`;
}

export function RequestDetailBody({ row, onClose }: { row: RequestRow; onClose?: () => void }) {
  const detail = useQuery({
    queryKey: ["request", row.id],
    queryFn: () => logsApi.get(row.id),
    staleTime: 60_000,
  });
  const { state, copy } = useCopy();
  const d = detail.data;
  const chip = httpStatusChip(row);
  const steps = d ? lifecycleSteps(row, d.timeline) : [];
  const pathEntries = (() => {
    if (!d?.path || d.path.length === 0) return null;
    const seen = new Map<string, number>();
    return d.path.map((hop) => {
      const base = `${hop.provider}:${hop.account_id ?? hop.account_name ?? ""}:${hop.outcome}:${hop.code ?? ""}:${hop.duration_ms ?? ""}`;
      const count = (seen.get(base) ?? 0) + 1;
      seen.set(base, count);
      return { key: `${base}#${count}`, hop };
    });
  })();

  return (
    <div className="flex h-full flex-col gap-4">
      <div className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <p className="truncate font-mono text-[15px] font-semibold text-fg num" title={row.id}>
            {row.id}
          </p>
          <p className="mt-0.5 text-xs text-fg-3 num">
            {formatClockSeconds(row.ts_ms)}
            {row.provider ? ` · ${kindLabel(row.provider)}` : ""}
          </p>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          <span
            className={`inline-flex h-[22px] items-center rounded-[7px] px-2 text-xs font-semibold num ${chip.cls}`}
          >
            {chip.label}
          </span>
          {onClose && (
            <button
              type="button"
              onClick={onClose}
              aria-label="Close request details"
              className="grid size-8 place-items-center rounded-[10px] border border-line bg-panel text-fg-3 transition-colors hover:bg-panel-2 hover:text-fg"
            >
              <X size={15} />
            </button>
          )}
        </div>
      </div>

      <div className="grid grid-cols-3 gap-2">
        <Metric label="TTFT" value={formatMs(row.ttft_ms ?? undefined)} />
        <Metric label="Duration" value={formatMs(row.duration_ms)} />
        <Metric
          label="Failovers"
          value={String(row.failovers)}
          tone={row.failovers > 0 ? "text-warn" : "text-fg"}
        />
      </div>

      {pathEntries && (
        <section aria-label="Routing path" className="rounded-[14px] border border-line bg-panel-2 p-3">
          <p className="mb-2 text-[10.5px] font-semibold tracking-wider text-fg-3 uppercase">Routing path</p>
          <div className="flex flex-wrap items-center gap-1.5">
            {row.key_name && (
              <>
                <span className="inline-flex h-6 items-center rounded-lg border border-line-2 bg-panel px-2 text-[11.5px] font-medium text-fg-2">
                  {row.key_name}
                </span>
                <ArrowRight size={12} className="shrink-0 text-fg-4" aria-hidden />
              </>
            )}
            {pathEntries.map(({ key, hop }, idx) => (
              <Fragment key={key}>
                <span
                  title={
                    [hop.model, hop.duration_ms != null ? formatMs(hop.duration_ms) : null, hop.code]
                      .filter(Boolean)
                      .join(" · ") || undefined
                  }
                  className={`inline-flex h-6 items-center rounded-lg border px-2 text-[11.5px] font-semibold num ${hopTone(hop)}`}
                >
                  {hopLabel(hop)}
                </span>
                {idx < pathEntries.length - 1 && (
                  <ArrowRight size={12} className="shrink-0 text-fg-4" aria-hidden />
                )}
              </Fragment>
            ))}
          </div>
        </section>
      )}

      <section aria-label="Request lifecycle">
        {detail.isPending && <Skeleton className="h-36" />}
        {detail.isError && (
          <ErrorState error={detail.error} onRetry={() => detail.refetch()} retrying={detail.isFetching} />
        )}
        {d && (
          <ol className="flex flex-col">
            {steps.map((s, i) => (
              <li key={s.key} className="relative flex gap-3 pb-3.5 last:pb-0">
                {i < steps.length - 1 && (
                  <span aria-hidden className="absolute top-3 left-[4px] h-full w-[2px] bg-line" />
                )}
                <span aria-hidden className={`relative z-10 mt-1 size-2.5 shrink-0 rounded-full ${s.dot}`} />
                <div className="min-w-0 flex-1">
                  <div className="flex items-baseline justify-between gap-2">
                    <span className={`truncate text-[13px] font-medium ${s.titleTone}`}>{s.title}</span>
                    <span className="shrink-0 font-mono text-xs text-fg-3 num">{s.offset}</span>
                  </div>
                  <p className="mt-0.5 truncate text-xs text-fg-3" title={s.subtitle}>
                    {s.subtitle}
                  </p>
                </div>
              </li>
            ))}
          </ol>
        )}
      </section>

      <div className="h-px bg-line" />

      <dl className="flex flex-col gap-2.5 text-xs">
        <KvRow label="Model" value={row.model} />
        <KvRow
          label="Provider · Acc"
          value={
            [row.provider ? kindLabel(row.provider) : null, row.account_name].filter(Boolean).join(" · ") ||
            "—"
          }
        />
        {row.error_code && <KvRow label="Error code" value={row.error_code} />}
        <KvRow
          label="Tokens"
          value={[
            `${compact(row.tokens.in)} in`,
            `${compact(row.tokens.out)} out`,
            row.tokens.cached > 0 ? `${compact(row.tokens.cached)} cached` : null,
            row.tokens.reasoning > 0 ? `${compact(row.tokens.reasoning)} reasoning` : null,
          ]
            .filter(Boolean)
            .join(" · ")}
        />
        <KvRow label="Client" value={row.key_name ?? "—"} />
      </dl>

      <div className="mt-auto grid grid-cols-2 gap-2 pt-2">
        <button
          type="button"
          onClick={() => copy(row.id)}
          className="inline-flex h-[36px] items-center justify-center gap-2 rounded-[10px] border border-line bg-panel-2 px-3.5 text-[13px] font-medium text-fg transition-colors hover:border-line-2 hover:bg-raise"
        >
          {state === "copied" ? <Check size={14} className="text-ok" /> : <Copy size={14} />}
          {state === "copied" ? "Copied" : "Copy ID"}
        </button>
        {row.account_id ? (
          <Link
            to="/accounts"
            className="inline-flex h-[36px] items-center justify-center gap-2 rounded-[10px] border border-line bg-panel-2 px-3.5 text-[13px] font-medium text-fg transition-colors hover:border-line-2 hover:bg-raise"
          >
            <UserRound size={14} />
            <span className="truncate">Open {row.account_name || "account"}</span>
          </Link>
        ) : (
          <span />
        )}
      </div>
    </div>
  );
}

/** Mobile modal wrapper; on desktop `RequestDetailBody` renders inline inside the right side panel. */
export function RequestDetail({ row, onClose }: { row: RequestRow | null; onClose: () => void }) {
  return (
    <Dialog open={row !== null} onClose={onClose} title="Request" width={540}>
      {row && <RequestDetailBody row={row} />}
    </Dialog>
  );
}

function Metric({ label, value, tone = "text-fg" }: { label: string; value: string; tone?: string }) {
  return (
    <div className="rounded-[12px] border border-line bg-panel-2 p-3">
      <p className="text-[11px] text-fg-3">{label}</p>
      <p className={`mt-1 truncate text-base leading-none font-semibold num ${tone}`}>{value}</p>
    </div>
  );
}

function KvRow({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex items-center justify-between gap-3">
      <dt className="shrink-0 text-fg-3">{label}</dt>
      <dd className="truncate text-right font-mono text-[12px] font-medium text-fg-2 num" title={value}>
        {value}
      </dd>
    </div>
  );
}
