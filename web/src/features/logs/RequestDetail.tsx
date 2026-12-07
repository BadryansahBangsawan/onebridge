import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Check, Copy, UserRound, X } from "lucide-react";
import type { RequestRow, TimelineEntry } from "../../lib/api";
import { api } from "../../lib/api";
import { formatMs } from "../../lib/entities";
import { compact } from "../../lib/observe";
import { Dialog } from "../../ui/Dialog";
import { ErrorState, Skeleton } from "../../ui/States";
import { useCopy } from "../shell/clipboard";
import { timelineOffset } from "./filters";
import { formatClockSeconds, httpStatusChip, shortModelName } from "./RequestTable";

const TIMELINE_LABEL: Record<TimelineEntry["kind"], string> = {
  attempt: "Routed",
  failover: "Failover",
  commit: "First token",
  error: "Failed",
  done: "Done",
};

const TIMELINE_DOT: Record<TimelineEntry["kind"], string> = {
  attempt: "bg-[#7aa2ff]",
  failover: "bg-warn",
  commit: "bg-lime",
  error: "bg-bad",
  done: "bg-ok",
};

export function lifecycleSteps(row: RequestRow, timeline: TimelineEntry[]) {
  if (timeline.length > 0) {
    return timeline.map((t, i) => ({
      key: `${t.ts_ms}-${t.kind}-${i}`,
      title: `${TIMELINE_LABEL[t.kind]}${t.account_name ? ` · ${t.account_name}` : ""}`,
      subtitle: t.code ? `${t.message} (${t.code})` : t.message,
      offset: `+${formatMs(timelineOffset(timeline, i))}`,
      dot: TIMELINE_DOT[t.kind],
    }));
  }
  const steps = [
    {
      key: "received",
      title: "Received",
      subtitle: row.key_name ? `Key ${row.key_name}` : "Request received",
      offset: "+0 ms",
      dot: "bg-fg-3",
    },
    {
      key: "routed",
      title: "Routed",
      subtitle: [row.provider, row.account_name].filter(Boolean).join(" · ") || shortModelName(row.model),
      // The row records no routing time; only the timeline does.
      offset: "",
      dot: "bg-[#7aa2ff]",
    },
  ];
  if (row.ttft_ms != null) {
    steps.push({
      key: "ttft",
      title: "First token",
      subtitle: "Time to first token",
      offset: `+${formatMs(row.ttft_ms)}`,
      dot: "bg-lime",
    });
  }
  steps.push({
    key: "done",
    title: row.error_code ? "Failed" : "Done",
    subtitle: row.error_code
      ? row.error_code
      : `${compact(row.tokens.in)} in · ${compact(row.tokens.out)} out`,
    offset: `+${formatMs(row.duration_ms)}`,
    dot: row.error_code ? "bg-bad" : "bg-ok",
  });
  return steps;
}

export function RequestDetailBody({ row, onClose }: { row: RequestRow; onClose?: () => void }) {
  const detail = useQuery({
    queryKey: ["request", row.id],
    queryFn: () => api.requests.get(row.id),
    staleTime: 60_000,
  });
  const { state, copy } = useCopy();
  const d = detail.data;
  const chip = httpStatusChip(row);
  const steps = d ? lifecycleSteps(row, d.timeline) : [];

  return (
    <div className="flex h-full flex-col gap-4">
      <div className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <p className="truncate text-[15px] font-semibold text-fg num" title={row.id}>
            {row.id}
          </p>
          <p className="mt-0.5 text-xs text-fg-3 num">
            {formatClockSeconds(row.ts_ms)}
            {row.provider ? ` · ${row.provider}` : ""}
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
        <Metric label="Tokens" value={compact(row.tokens.in + row.tokens.out)} />
      </div>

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
                    <span className="truncate text-[13px] font-medium text-fg">{s.title}</span>
                    <span className="shrink-0 text-xs text-fg-3 num">{s.offset}</span>
                  </div>
                  <p className="mt-0.5 truncate text-xs text-fg-3">{s.subtitle}</p>
                </div>
              </li>
            ))}
          </ol>
        )}
      </section>

      <div className="h-px bg-line" />

      <dl className="flex flex-col gap-2.5 text-xs">
        <KvRow label="Model" value={shortModelName(row.model)} />
        <KvRow label="Provider" value={row.provider ?? "—"} />
        <KvRow label="Account" value={row.account_name ?? "—"} />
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

      <div className="mt-auto flex items-center gap-2 pt-2">
        <button
          type="button"
          onClick={() => copy(row.id)}
          className="inline-flex h-[34px] items-center justify-center gap-2 rounded-[10px] border border-line bg-panel px-3.5 text-[13px] font-medium text-fg transition-colors hover:border-line-2 hover:bg-panel-2"
        >
          {state === "copied" ? <Check size={14} className="text-ok" /> : <Copy size={14} />}
          {state === "copied" ? "Copied" : "Copy ID"}
        </button>
        {row.account_id ? (
          <Link
            to="/accounts"
            className="inline-flex h-[34px] items-center justify-center gap-2 rounded-[10px] border border-line bg-panel px-3.5 text-[13px] font-medium text-fg transition-colors hover:border-line-2 hover:bg-panel-2"
          >
            <UserRound size={14} />
            Open account
          </Link>
        ) : null}
      </div>
    </div>
  );
}

/** Mobile modal wrapper; on desktop `RequestDetailBody` renders inline inside the right inspector. */
export function RequestDetail({ row, onClose }: { row: RequestRow | null; onClose: () => void }) {
  return (
    <Dialog open={row !== null} onClose={onClose} title="Request" width={540}>
      {row && <RequestDetailBody row={row} />}
    </Dialog>
  );
}

function Metric({ label, value }: { label: string; value: string }) {
  return (
    <div className="rounded-[12px] bg-panel-2 p-3">
      <p className="text-[11px] text-fg-3">{label}</p>
      <p className="mt-1 truncate text-base leading-none font-semibold text-fg num">{value}</p>
    </div>
  );
}

function KvRow({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex items-center justify-between gap-3">
      <dt className="shrink-0 text-fg-3">{label}</dt>
      <dd className="truncate text-right font-medium text-fg-2 num" title={value}>
        {value}
      </dd>
    </div>
  );
}
