import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Check, Copy, ExternalLink, X } from "lucide-react";
import type { RequestRow, TimelineEntry } from "../../lib/api";
import { api } from "../../lib/api";
import { formatMs } from "../../lib/entities";
import { formatDateTime } from "../../lib/format";
import { compact, formatClock, requestLabel, requestTone } from "../../lib/observe";
import { Dialog } from "../../ui/Dialog";
import { Pill } from "../../ui/Pill";
import { ErrorState, Skeleton } from "../../ui/States";
import { useCopy } from "../shell/clipboard";
import { timelineOffset } from "./filters";

const TIMELINE_LABEL: Record<TimelineEntry["kind"], string> = {
  attempt: "Routed",
  failover: "Failover",
  commit: "First token",
  error: "Failed",
  done: "Done",
};

const TIMELINE_DOT: Record<TimelineEntry["kind"], string> = {
  attempt: "border-fg-3 bg-panel",
  failover: "border-warn bg-warn",
  commit: "border-lime bg-lime",
  error: "border-bad bg-bad",
  done: "border-ok bg-ok",
};

export function RequestDetailBody({ row, onClose }: { row: RequestRow; onClose?: () => void }) {
  const detail = useQuery({
    queryKey: ["request", row.id],
    queryFn: () => api.requests.get(row.id),
    staleTime: 60_000,
  });
  const { state, copy } = useCopy();
  const d = detail.data;

  return (
    <div className="flex flex-col gap-4">
      <div className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <p className="truncate text-sm font-semibold text-fg num" title={row.id}>
            {row.id}
          </p>
          <p className="mt-0.5 text-xs text-fg-3 num">
            {formatClock(row.ts_ms)}
            {row.provider ? ` · ${row.provider}` : ""}
          </p>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          <Pill tone={requestTone(row)}>{requestLabel(row)}</Pill>
          {onClose && (
            <button
              type="button"
              onClick={onClose}
              aria-label="Close request details"
              className="grid size-7 place-items-center rounded-lg text-fg-3 hover:bg-panel-2 hover:text-fg"
            >
              <X size={14} />
            </button>
          )}
        </div>
      </div>

      <div className="grid grid-cols-3 gap-2">
        <Metric label="TTFT" value={formatMs(row.ttft_ms ?? undefined)} />
        <Metric label="Duration" value={formatMs(row.duration_ms)} />
        <Metric label="Failovers" value={String(row.failovers)} />
      </div>

      <section aria-labelledby="timeline-title">
        <h3 id="timeline-title" className="text-xs font-semibold text-fg-2">
          Failover timeline
        </h3>
        {detail.isPending && <Skeleton className="mt-2.5 h-24" />}
        {detail.isError && (
          <ErrorState error={detail.error} onRetry={() => detail.refetch()} retrying={detail.isFetching} />
        )}
        {d && d.timeline.length === 0 && (
          <p className="mt-2 rounded-xl border border-dashed border-line-2 px-3 py-4 text-center text-xs text-fg-3">
            No retries — first attempt served this request.
          </p>
        )}
        {d && d.timeline.length > 0 && (
          <ol className="mt-2.5 flex flex-col">
            {d.timeline.map((t, i) => (
              <li
                key={`${t.ts_ms}-${t.kind}-${t.message}`}
                className="relative flex gap-2.5 pb-3.5 last:pb-0"
              >
                {i < d.timeline.length - 1 && (
                  <span aria-hidden className="absolute top-3 left-[4px] h-full w-px bg-line-3" />
                )}
                <span
                  aria-hidden
                  className={`relative z-10 mt-1 size-2 shrink-0 rounded-full border-2 ${TIMELINE_DOT[t.kind]}`}
                />
                <div className="min-w-0 flex-1">
                  <div className="flex items-baseline justify-between gap-2">
                    <span className="truncate text-xs font-medium text-fg">
                      {TIMELINE_LABEL[t.kind]}
                      {t.account_name ? ` · ${t.account_name}` : ""}
                    </span>
                    <span className="shrink-0 text-[11px] text-fg-3 num">
                      +{formatMs(timelineOffset(d.timeline, i))}
                    </span>
                  </div>
                  <p className="mt-0.5 text-[11.5px] leading-snug text-fg-3">{t.message}</p>
                  {t.code && <p className="mt-0.5 text-[11px] text-bad num">{t.code}</p>}
                </div>
              </li>
            ))}
          </ol>
        )}
      </section>

      <div className="h-px bg-line" />

      <dl className="flex flex-col gap-2 text-xs">
        <KvRow label="Model" value={row.model} />
        <KvRow label="Provider" value={row.provider ?? "—"} />
        <KvRow label="Account" value={row.account_name ?? "—"} />
        <KvRow label="Tokens" value={`${compact(row.tokens.in)} in · ${compact(row.tokens.out)} out`} />
        <KvRow label="Key" value={row.key_name ?? "—"} />
        <KvRow label="Time" value={formatDateTime(row.ts_ms)} />
      </dl>

      <div className="flex gap-2 pt-1">
        <button
          type="button"
          onClick={() => copy(row.id)}
          className="inline-flex h-8 flex-1 items-center justify-center gap-1.5 rounded-[10px] border border-line bg-panel-2 px-3 text-xs font-medium text-fg hover:border-line-2 hover:bg-raise"
        >
          {state === "copied" ? <Check size={13} className="text-ok" /> : <Copy size={13} />}
          {state === "copied" ? "Copied" : "Copy ID"}
        </button>
        {row.account_id ? (
          <Link
            to="/accounts"
            className="inline-flex h-8 flex-1 items-center justify-center gap-1.5 rounded-[10px] border border-line bg-panel-2 px-3 text-xs font-medium text-fg hover:border-line-2 hover:bg-raise"
          >
            <ExternalLink size={12} />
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
    <div className="rounded-xl border border-line/70 bg-panel-2 px-2.5 py-2">
      <p className="text-[10.5px] text-fg-3">{label}</p>
      <p className="mt-0.5 truncate text-sm font-semibold num">{value}</p>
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
