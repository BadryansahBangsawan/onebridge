import { useQuery } from "@tanstack/react-query";
import { Check, Copy } from "lucide-react";
import type { RequestRow, TimelineEntry } from "../../lib/api";
import { api } from "../../lib/api";
import { formatMs } from "../../lib/entities";
import { formatDateTime } from "../../lib/format";
import { requestLabel, requestTone } from "../../lib/observe";
import { Dialog } from "../../ui/Dialog";
import { Pill } from "../../ui/Pill";
import { ErrorState, Skeleton } from "../../ui/States";
import { useCopy } from "../shell/clipboard";
import { timelineOffset } from "./filters";

const TIMELINE_LABEL: Record<TimelineEntry["kind"], string> = {
  attempt: "Attempt",
  failover: "Failover",
  commit: "Committed",
  error: "Error",
  done: "Done",
};

const TIMELINE_DOT: Record<TimelineEntry["kind"], string> = {
  attempt: "border-fg-3 bg-panel",
  failover: "border-warn bg-warn",
  commit: "border-ok bg-ok",
  error: "border-bad bg-bad",
  done: "border-fg-3 bg-fg-3",
};

export function RequestDetail({ row, onClose }: { row: RequestRow | null; onClose: () => void }) {
  const detail = useQuery({
    queryKey: ["request", row?.id],
    queryFn: () => api.requests.get(row?.id ?? ""),
    enabled: row !== null,
    staleTime: 60_000,
  });
  const { state, copy } = useCopy();
  const d = detail.data;

  return (
    <Dialog open={row !== null} onClose={onClose} title="Request" width={620}>
      {row && (
        <div className="flex flex-col gap-5">
          <div className="flex items-center justify-between gap-3">
            <div className="flex items-center gap-2">
              <Pill tone={requestTone(row)}>{requestLabel(row)}</Pill>
              <span className="text-[12px] text-fg-3 num">{formatDateTime(row.ts_ms)}</span>
            </div>
            <button
              type="button"
              onClick={() => copy(row.id)}
              className="inline-flex items-center gap-1.5 rounded-lg px-2 py-1 text-[11px] text-fg-3 hover:bg-panel-2 hover:text-fg num"
            >
              {state === "copied" ? <Check size={12} className="text-ok" /> : <Copy size={12} />}
              {row.id}
            </button>
          </div>

          <dl className="grid grid-cols-2 gap-x-4 gap-y-2.5 text-[13px]">
            <Field label="Model" value={row.model} />
            <Field
              label="Served as"
              value={row.served_model && row.served_model !== row.model ? row.served_model : "—"}
            />
            <Field label="Provider" value={row.provider ?? "—"} />
            <Field label="Account" value={row.account_name ?? "—"} />
            <Field label="Key" value={row.key_name ?? "—"} />
            <Field label="Failovers" value={String(row.failovers)} />
            <Field label="TTFT" value={formatMs(row.ttft_ms ?? undefined)} />
            <Field label="Duration" value={formatMs(row.duration_ms)} />
          </dl>

          <div className="rounded-xl bg-panel-2 px-3.5 py-3">
            <p className="text-[11px] text-fg-3 uppercase">Tokens</p>
            <div className="mt-1.5 grid grid-cols-4 gap-2 text-center">
              {[
                ["In", row.tokens.in],
                ["Out", row.tokens.out],
                ["Cached", row.tokens.cached],
                ["Reasoning", row.tokens.reasoning],
              ].map(([label, n]) => (
                <div key={label}>
                  <p className="text-[15px] font-semibold num">{n}</p>
                  <p className="text-[10px] text-fg-3">{label}</p>
                </div>
              ))}
            </div>
          </div>

          <section aria-labelledby="timeline-title">
            <h3 id="timeline-title" className="text-[13px] font-semibold">
              Failover timeline
            </h3>
            {detail.isPending && <Skeleton className="mt-3 h-24" />}
            {detail.isError && (
              <ErrorState
                error={detail.error}
                onRetry={() => detail.refetch()}
                retrying={detail.isFetching}
              />
            )}
            {d && d.timeline.length === 0 && (
              <p className="mt-2 rounded-xl border border-dashed border-line-2 px-3.5 py-5 text-center text-[12px] text-fg-3">
                No retries or failovers — the first attempt served this request.
              </p>
            )}
            {d && d.timeline.length > 0 && (
              <ol className="mt-3">
                {d.timeline.map((t, i) => (
                  <li
                    key={`${t.ts_ms}-${t.kind}-${t.message}`}
                    className="relative flex gap-3 pb-4 last:pb-0"
                  >
                    {i < d.timeline.length - 1 && (
                      <span aria-hidden className="absolute top-3.5 left-[5px] h-full w-px bg-line-2" />
                    )}
                    <span
                      aria-hidden
                      className={`relative z-10 mt-1 size-2.5 shrink-0 rounded-full border-2 ${TIMELINE_DOT[t.kind]}`}
                    />
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                        <span className="text-[11px] font-semibold tracking-[0.04em] text-fg-3 uppercase">
                          {TIMELINE_LABEL[t.kind]}
                        </span>
                        <span className="text-[11px] text-fg-3 num">
                          +{formatMs(timelineOffset(d.timeline, i))}
                        </span>
                        {t.provider && <span className="text-[11px] text-fg-2">{t.provider}</span>}
                        {t.account_name && <span className="text-[11px] text-fg-3">· {t.account_name}</span>}
                      </div>
                      <p className="mt-0.5 text-[12.5px] leading-snug">{t.message}</p>
                      {t.code && <p className="mt-0.5 text-[11px] text-bad num">{t.code}</p>}
                    </div>
                  </li>
                ))}
              </ol>
            )}
          </section>
        </div>
      )}
    </Dialog>
  );
}

function Field({ label, value }: { label: string; value: string }) {
  return (
    <div className="min-w-0">
      <dt className="text-[11px] text-fg-3">{label}</dt>
      <dd className="truncate font-medium" title={value}>
        {value}
      </dd>
    </div>
  );
}
