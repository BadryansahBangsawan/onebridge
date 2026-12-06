import { useVirtualizer } from "@tanstack/react-virtual";
import { ArrowLeftRight } from "lucide-react";
import { type ReactNode, useEffect, useRef } from "react";
import type { RequestRow } from "../../lib/api";
import { formatMs, kindLabel } from "../../lib/entities";
import { formatDateTime } from "../../lib/format";
import { compact, formatClock, requestLabel, requestTone } from "../../lib/observe";
import { useMediaQuery } from "../../lib/useMediaQuery";
import { Pill } from "../../ui/Pill";
import { ProviderLogo } from "../../ui/ProviderLogo";

const DESKTOP_GRID = "grid-cols-[70px_minmax(0,1.4fr)_100px_96px_76px_62px_68px_98px]";

function Tokens({ row }: { row: RequestRow }) {
  return (
    <span
      className="text-xs text-fg-2 num"
      title={`in ${row.tokens.in} · out ${row.tokens.out} · cached ${row.tokens.cached} · reasoning ${row.tokens.reasoning}`}
    >
      {compact(row.tokens.in)} → {compact(row.tokens.out)}
    </span>
  );
}

/**
 * Virtualised request log matching Pairdraw v2 table & mobile rows.
 */
export function RequestTable({
  rows,
  onSelect,
  selectedId,
  footer,
}: {
  rows: RequestRow[];
  onSelect: (row: RequestRow) => void;
  selectedId?: string | null;
  footer?: ReactNode;
}) {
  const scrollRef = useRef<HTMLElement>(null);
  const desktop = useMediaQuery("(min-width: 1024px)");
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => (desktop ? 52 : 68),
    overscan: 12,
  });
  // biome-ignore lint/correctness/useExhaustiveDependencies: re-measure when the layout switches
  useEffect(() => virtualizer.measure(), [desktop]);

  return (
    <div className="panel overflow-hidden p-2">
      <div
        aria-hidden
        className={`hidden items-center gap-3 border-b border-line px-3.5 py-2.5 text-xs text-fg-3 lg:grid ${DESKTOP_GRID}`}
      >
        <span>Time</span>
        <span>Model</span>
        <span>Account</span>
        <span>Key</span>
        <span>Status</span>
        <span className="text-right">TTFT</span>
        <span className="text-right">Duration</span>
        <span className="text-right">Tokens</span>
      </div>

      <section
        ref={scrollRef}
        aria-label="Request log"
        className="max-h-[calc(100dvh-310px)] min-h-[260px] overflow-y-auto pt-1"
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
                className={`absolute inset-x-0 block w-full cursor-pointer rounded-[12px] border text-left outline-offset-[-2px] transition-colors ${
                  active
                    ? "border-lime/25 bg-lime/[0.04]"
                    : "border-transparent hover:bg-panel-2/70 focus-visible:bg-panel-2"
                }`}
                style={{ transform: `translateY(${item.start}px)` }}
              >
                {/* desktop row */}
                <div
                  className={`hidden h-[50px] items-center gap-3 px-3.5 text-[12.5px] lg:grid ${DESKTOP_GRID}`}
                >
                  <span className="text-fg-3 num" title={formatDateTime(row.ts_ms)}>
                    {formatClock(row.ts_ms)}
                  </span>

                  <div className="flex min-w-0 items-center gap-2">
                    <ProviderLogo
                      kind={row.provider ?? "openai-compat"}
                      name={row.provider ? kindLabel(row.provider) : row.model}
                      size={22}
                    />
                    <span className="truncate font-medium text-fg">{row.model}</span>
                    {row.failovers > 0 && (
                      <span
                        title={`${row.failovers} failover${row.failovers === 1 ? "" : "s"}`}
                        className="inline-flex shrink-0 items-center gap-1 rounded-md border border-warn/25 bg-warn/12 px-1.5 py-0.5 text-[10.5px] font-semibold text-warn num"
                      >
                        <ArrowLeftRight size={10} />
                        {row.failovers}
                      </span>
                    )}
                  </div>

                  <span className="truncate text-fg-2">{row.account_name ?? "—"}</span>
                  <span className="truncate text-fg-3">{row.key_name ?? "—"}</span>
                  <div>
                    <Pill tone={requestTone(row)} dot={false}>
                      {requestLabel(row)}
                    </Pill>
                  </div>
                  <span className="text-right text-fg-2 num">{formatMs(row.ttft_ms ?? undefined)}</span>
                  <span className="text-right text-fg-2 num">{formatMs(row.duration_ms)}</span>
                  <span className="text-right">
                    <Tokens row={row} />
                  </span>
                </div>

                {/* phone row */}
                <div className="flex items-center justify-between gap-3 px-3 py-2.5 lg:hidden">
                  <div className="flex min-w-0 items-center gap-2.5">
                    <ProviderLogo
                      kind={row.provider ?? "openai-compat"}
                      name={row.provider ? kindLabel(row.provider) : row.model}
                      size={26}
                    />
                    <div className="min-w-0">
                      <p className="flex items-center gap-1.5">
                        <span className="truncate text-[13px] font-medium text-fg">{row.model}</span>
                        {row.failovers > 0 && (
                          <span className="inline-flex shrink-0 items-center gap-0.5 rounded bg-warn/15 px-1 text-[10px] font-semibold text-warn num">
                            ⇄{row.failovers}
                          </span>
                        )}
                      </p>
                      <p className="truncate text-[11px] text-fg-3 num">
                        {formatClock(row.ts_ms)}
                        {row.account_name ? ` · ${row.account_name}` : ""}
                        {row.key_name ? ` · ${row.key_name}` : ""}
                      </p>
                    </div>
                  </div>
                  <div className="flex shrink-0 flex-col items-end gap-1">
                    <Pill tone={requestTone(row)} dot={false}>
                      {requestLabel(row)}
                    </Pill>
                    <span className="text-[11px] text-fg-3 num">
                      {row.ttft_ms != null ? `${formatMs(row.ttft_ms)} · ` : ""}
                      {formatMs(row.duration_ms)}
                    </span>
                  </div>
                </div>
              </button>
            );
          })}
        </div>
      </section>

      {footer && <div className="border-t border-line px-3.5 pt-2.5 pb-1">{footer}</div>}
    </div>
  );
}
