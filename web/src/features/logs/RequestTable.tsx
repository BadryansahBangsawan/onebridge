import { useVirtualizer } from "@tanstack/react-virtual";
import { useEffect, useRef } from "react";
import type { RequestRow } from "../../lib/api";
import { formatMs } from "../../lib/entities";
import { formatDateTime } from "../../lib/format";
import { compact, formatClock, requestLabel, requestTone } from "../../lib/observe";
import { useMediaQuery } from "../../lib/useMediaQuery";
import { Pill } from "../../ui/Pill";

// Desktop keeps model flexible; account and failovers only appear from xl up.
const DESKTOP_GRID =
  "grid-cols-[72px_94px_minmax(0,1fr)_110px_64px_64px_92px] xl:grid-cols-[72px_94px_minmax(0,1fr)_120px_110px_64px_64px_100px_56px]";

function Tokens({ row }: { row: RequestRow }) {
  return (
    <span
      className="text-[12px] text-fg-2 num"
      title={`in ${row.tokens.in} · out ${row.tokens.out} · cached ${row.tokens.cached} · reasoning ${row.tokens.reasoning}`}
    >
      {compact(row.tokens.in)} / {compact(row.tokens.out)}
    </span>
  );
}

/**
 * Virtualised request log. Rows are a grid rather than a <table> so each virtual row can be
 * positioned with a transform; role attributes keep the table semantics for screen readers.
 */
export function RequestTable({
  rows,
  onSelect,
  selectedId,
}: {
  rows: RequestRow[];
  onSelect: (row: RequestRow) => void;
  selectedId?: string | null;
}) {
  const scrollRef = useRef<HTMLElement>(null);
  const desktop = useMediaQuery("(min-width: 1024px)");
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => (desktop ? 52 : 84),
    overscan: 12,
  });
  // Rows change height between the desktop table and the phone card.
  // biome-ignore lint/correctness/useExhaustiveDependencies: re-measure when the layout switches
  useEffect(() => virtualizer.measure(), [desktop]);

  return (
    <div className="panel overflow-hidden">
      <div
        aria-hidden
        className={`hidden items-center gap-3 border-b border-line px-4 py-2.5 text-[11px] font-medium text-fg-3 lg:grid ${DESKTOP_GRID}`}
      >
        <span>Time</span>
        <span>Status</span>
        <span>Model</span>
        <span>Provider</span>
        <span className="hidden xl:block">Account</span>
        <span className="text-right">TTFT</span>
        <span className="text-right">Took</span>
        <span className="text-right">Tokens</span>
        <span className="hidden text-right xl:block">Retries</span>
      </div>

      <section
        ref={scrollRef}
        aria-label="Request log"
        className="max-h-[calc(100dvh-330px)] min-h-[240px] overflow-y-auto lg:max-h-[calc(100dvh-300px)]"
      >
        <div style={{ height: virtualizer.getTotalSize(), position: "relative" }}>
          {virtualizer.getVirtualItems().map((item) => {
            const row = rows[item.index];
            if (!row) return null;
            const active = row.id === selectedId;
            return (
              <button
                type="button"
                key={row.id}
                aria-label={`Request ${row.model} at ${formatDateTime(row.ts_ms)}, ${requestLabel(row)}`}
                data-status={active ? "active" : undefined}
                onClick={() => onSelect(row)}
                className="absolute inset-x-0 block w-full cursor-pointer border-b border-line/70 text-left outline-offset-[-2px] hover:bg-panel-2/70 focus-visible:bg-panel-2 data-[status=active]:bg-panel-2"
                style={{ transform: `translateY(${item.start}px)` }}
              >
                {/* desktop row */}
                <div className={`hidden items-center gap-3 px-4 py-3 text-[12.5px] lg:grid ${DESKTOP_GRID}`}>
                  <span className="text-fg-2 num" title={formatDateTime(row.ts_ms)}>
                    {formatClock(row.ts_ms)}
                  </span>
                  <span>
                    <Pill tone={requestTone(row)} dot={false}>
                      {requestLabel(row)}
                    </Pill>
                  </span>
                  <span className="min-w-0">
                    <span className="block truncate font-medium">{row.model}</span>
                    {row.served_model && row.served_model !== row.model && (
                      <span className="block truncate text-[10.5px] text-fg-3">{row.served_model}</span>
                    )}
                  </span>
                  <span className="truncate text-fg-2">{row.provider ?? "—"}</span>
                  <span className="hidden truncate text-fg-2 xl:block">{row.account_name ?? "—"}</span>
                  <span className="text-right text-fg-2 num">{formatMs(row.ttft_ms ?? undefined)}</span>
                  <span className="text-right text-fg-2 num">{formatMs(row.duration_ms)}</span>
                  <span className="text-right">
                    <Tokens row={row} />
                  </span>
                  <span
                    className={`hidden text-right num xl:block ${row.failovers > 0 ? "text-warn" : "text-fg-3"}`}
                  >
                    {row.failovers || "—"}
                  </span>
                </div>

                {/* phone card */}
                <div className="flex flex-col gap-1.5 px-4 py-3 lg:hidden">
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-[11px] text-fg-3 num">{formatClock(row.ts_ms)}</span>
                    <Pill tone={requestTone(row)} dot={false}>
                      {requestLabel(row)}
                    </Pill>
                  </div>
                  <p className="truncate text-[13px] font-medium">{row.model}</p>
                  <p className="truncate text-[11px] text-fg-3">
                    {row.provider ?? "—"}
                    {row.account_name ? ` · ${row.account_name}` : ""} · {formatMs(row.duration_ms)} ·{" "}
                    {compact(row.tokens.in + row.tokens.out)} tok
                  </p>
                </div>
              </button>
            );
          })}
        </div>
      </section>
    </div>
  );
}
