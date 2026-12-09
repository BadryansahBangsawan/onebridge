import { useVirtualizer } from "@tanstack/react-virtual";
import { GitBranch, Repeat2 } from "lucide-react";
import { type ReactNode, useEffect, useRef } from "react";
import type { RequestRow } from "../../lib/api";
import { formatMs, kindLabel } from "../../lib/entities";
import { formatDateTime } from "../../lib/format";
import { compact, requestLabel, requestTone } from "../../lib/observe";
import { useMediaQuery } from "../../lib/useMediaQuery";
import { useProviderProfiles } from "../../lib/useProviderProfile";
import { ProviderLogo } from "../../ui/ProviderLogo";

const DESKTOP_GRID = "grid-cols-[58px_minmax(180px,1.6fr)_66px_64px_76px_48px_46px_74px]";

const clockSeconds = new Intl.DateTimeFormat(undefined, {
  hour: "2-digit",
  minute: "2-digit",
  second: "2-digit",
  hour12: false,
});

export function formatClockSeconds(ms: number): string {
  return clockSeconds.format(new Date(ms));
}

export function shortModelName(model: string): string {
  if (model.startsWith("combo:") || model.startsWith("auto/")) return model;
  const idx = model.indexOf("/");
  return idx > 0 ? model.slice(idx + 1) : model;
}

const SHORT_ERROR: Record<string, string> = {
  quota_exhausted: "quota",
  quota: "quota",
  rate_limited: "rate",
  rate_limit: "rate",
  model_at_capacity: "cap",
  capacity: "cap",
  upstream_failed: "upstr",
  upstream_error: "upstr",
  server_error: "upstr",
  auth_failed: "auth",
  auth: "auth",
  no_active_account: "no account",
  account_cooling: "cooling",
  account_busy: "busy",
  upstream_error_reply: "upstr",
  upstream_empty_stream: "empty",
  upstream_first_byte_timeout: "timeout",
  model_not_found: "no model",
};

function shortErrorCode(code: string | null | undefined): string | null {
  if (!code) return null;
  return SHORT_ERROR[code] ?? (code.length > 8 ? `${code.slice(0, 7)}…` : code);
}

export function httpStatusChip(row: RequestRow): { label: string; cls: string; reason: string | null } {
  const code = row.http_status;
  if (typeof code === "number") {
    const cls =
      code >= 200 && code < 300
        ? "bg-ok/12 text-ok"
        : code === 429 || code === 409
          ? "bg-warn/12 text-warn"
          : "bg-bad/12 text-bad";
    return { label: String(code), cls, reason: code >= 400 ? shortErrorCode(row.error_code) : null };
  }
  // Older servers send only ok/error: show their label rather than guess a code.
  return {
    label: requestLabel(row),
    cls: requestTone(row) === "ok" ? "bg-ok/12 text-ok" : "bg-bad/12 text-bad",
    reason: null,
  };
}

function Tokens({ row }: { row: RequestRow }) {
  if (row.tokens.in === 0 && row.tokens.out === 0) {
    return <span className="text-xs text-fg-4 num">—</span>;
  }
  return (
    <span
      className="text-xs text-fg-2 num"
      title={`in ${row.tokens.in} · out ${row.tokens.out} · cached ${row.tokens.cached} · reasoning ${row.tokens.reasoning}`}
    >
      {compact(row.tokens.in)} → {compact(row.tokens.out)}
    </span>
  );
}

/** Virtualised bento-card request log matching Pairdraw v3 table & mobile rows. */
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
  const profileFor = useProviderProfiles();
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => (desktop ? 56 : 70),
    overscan: 12,
  });
  // biome-ignore lint/correctness/useExhaustiveDependencies: re-measure when the layout switches
  useEffect(() => virtualizer.measure(), [desktop]);

  return (
    <div className="panel flex flex-col overflow-hidden p-2.5 sm:p-3">
      <div
        aria-hidden
        className={`hidden items-center gap-2 px-3 py-2 text-xs text-fg-3 lg:grid ${DESKTOP_GRID}`}
      >
        <span>Time</span>
        <span>Model</span>
        <span>Account</span>
        <span>Key</span>
        <span>Status</span>
        <span>TTFT</span>
        <span>Dur</span>
        <span className="text-right">Tokens</span>
      </div>

      <section
        ref={scrollRef}
        aria-label="Request log"
        className="max-h-[calc(100dvh-168px)] min-h-[340px] flex-1 overflow-y-auto pt-0.5 lg:max-h-[calc(100dvh-280px)]"
      >
        <div style={{ height: virtualizer.getTotalSize(), position: "relative" }}>
          {virtualizer.getVirtualItems().map((item) => {
            const row = rows[item.index];
            if (!row) return null;
            const active = row.id === selectedId || (!selectedId && item.index === 0);
            const chip = httpStatusChip(row);
            const displayModel = shortModelName(row.model);
            const isCombo = row.model.startsWith("combo:");
            return (
              <div
                key={row.id}
                className="absolute inset-x-0 pb-1.5"
                style={{ transform: `translateY(${item.start}px)` }}
              >
                <button
                  type="button"
                  aria-label={`Request ${row.model} at ${formatDateTime(row.ts_ms)}, ${requestLabel(row)}`}
                  data-status={active ? "active" : undefined}
                  onClick={() => onSelect(row)}
                  className={`block w-full cursor-pointer rounded-[12px] border text-left outline-offset-[-2px] transition-colors ${
                    active
                      ? "border-lime/45 bg-lime/[0.05]"
                      : "border-line bg-panel-2/45 hover:border-line-2 hover:bg-panel-2 focus-visible:bg-panel-2"
                  }`}
                >
                  {/* desktop row */}
                  <div
                    className={`hidden h-[48px] items-center gap-2 px-3 text-[12.5px] lg:grid ${DESKTOP_GRID}`}
                  >
                    <span className="text-fg-3 num" title={formatDateTime(row.ts_ms)}>
                      {formatClockSeconds(row.ts_ms)}
                    </span>

                    <div className="flex min-w-0 items-center gap-2">
                      {isCombo ? (
                        <span className="grid size-[22px] shrink-0 place-items-center rounded-[7px] bg-lime/15 text-lime">
                          <GitBranch size={12} />
                        </span>
                      ) : (
                        <ProviderLogo
                          kind={row.provider ?? "openai-compat"}
                          name={row.provider ? kindLabel(row.provider) : row.model}
                          profile={profileFor(row.provider)}
                          size={22}
                        />
                      )}
                      <span className="truncate font-medium text-fg" title={row.model}>
                        {displayModel}
                      </span>
                      {row.failovers > 0 && (
                        <span
                          title={`${row.failovers} failover${row.failovers === 1 ? "" : "s"}`}
                          className="inline-flex h-5 shrink-0 items-center gap-1 rounded-[6px] bg-warn/12 px-1.5 text-[11px] font-semibold text-warn num"
                        >
                          <Repeat2 size={11} />
                          {row.failovers}
                        </span>
                      )}
                    </div>

                    <span className="truncate text-fg-2">{row.account_name ?? "—"}</span>
                    <span className="truncate text-fg-3">{row.key_name ?? "—"}</span>
                    <div className="flex items-center gap-1.5 overflow-hidden">
                      <span
                        className={`inline-flex h-[22px] shrink-0 items-center rounded-[7px] px-2 text-xs font-semibold num ${chip.cls}`}
                      >
                        {chip.label}
                      </span>
                      {chip.reason && (
                        <span className="truncate text-[11px] text-fg-3" title={row.error_code ?? undefined}>
                          {chip.reason}
                        </span>
                      )}
                    </div>
                    <span className="text-fg-2 num">{formatMs(row.ttft_ms ?? undefined)}</span>
                    <span className="text-fg-2 num">{formatMs(row.duration_ms)}</span>
                    <span className="text-right">
                      <Tokens row={row} />
                    </span>
                  </div>

                  {/* phone row */}
                  <div className="flex h-[62px] items-center justify-between gap-3 px-2.5 lg:hidden">
                    <div className="flex min-w-0 items-center gap-3">
                      {isCombo ? (
                        <span className="grid size-[30px] shrink-0 place-items-center rounded-[9px] bg-lime/15 text-lime">
                          <GitBranch size={14} />
                        </span>
                      ) : (
                        <ProviderLogo
                          kind={row.provider ?? "openai-compat"}
                          name={row.provider ? kindLabel(row.provider) : row.model}
                          profile={profileFor(row.provider)}
                          size={30}
                        />
                      )}
                      <div className="min-w-0">
                        <p className="flex items-center gap-1.5">
                          <span className="truncate text-[13.5px] font-semibold text-fg" title={row.model}>
                            {displayModel}
                          </span>
                          {row.failovers > 0 && (
                            <Repeat2
                              size={12}
                              className="shrink-0 text-warn"
                              aria-label={`${row.failovers} failovers`}
                            />
                          )}
                        </p>
                        <p className="mt-0.5 truncate text-[11.5px] text-fg-3 num">
                          {formatClockSeconds(row.ts_ms)}
                          {row.account_name ? ` · ${row.account_name}` : ""}
                          {row.key_name ? ` · ${row.key_name}` : ""}
                        </p>
                      </div>
                    </div>
                    <div className="flex shrink-0 flex-col items-end gap-1">
                      <div className="flex items-center gap-1">
                        <span
                          className={`inline-flex h-[22px] items-center rounded-[7px] px-2 text-xs font-semibold num ${chip.cls}`}
                        >
                          {chip.label}
                        </span>
                        {chip.reason && <span className="text-[11px] text-fg-3">{chip.reason}</span>}
                      </div>
                      <span className="text-[11px] text-fg-3 num">
                        {row.ttft_ms != null ? `${formatMs(row.ttft_ms)} · ` : ""}
                        {formatMs(row.duration_ms)}
                      </span>
                    </div>
                  </div>
                </button>
              </div>
            );
          })}
        </div>
      </section>

      {footer && <div className="border-t border-line px-2 pt-2.5 pb-0.5">{footer}</div>}
    </div>
  );
}
