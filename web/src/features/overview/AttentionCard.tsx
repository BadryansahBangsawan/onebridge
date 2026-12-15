import { Link } from "@tanstack/react-router";
import { Check, CheckCircle2, Loader2 } from "lucide-react";
import { useState } from "react";
import type { Attention } from "../../lib/api";
import { kindLabel } from "../../lib/entities";
import { formatAgo } from "../../lib/format";
import { formatClock } from "../../lib/observe";
import { useProviderProfiles } from "../../lib/useProviderProfile";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { attentionTone } from "./derive";

export function AttentionCard({
  attention,
  onRelogin,
  onProbe,
  probingAccountId,
  probedAccountIds,
  probeError,
}: {
  attention: Attention[];
  onRelogin?: (item: Attention, trigger: HTMLElement) => void;
  onProbe?: (item: Attention) => void;
  probingAccountId?: string | null;
  probedAccountIds?: Set<string>;
  probeError?: string | null;
}) {
  const profileFor = useProviderProfiles();
  const [showAll, setShowAll] = useState(false);
  const visible = showAll ? attention : attention.slice(0, 4);
  return (
    <section
      className="panel flex h-full min-w-0 flex-col p-[18px] sm:p-[22px]"
      aria-labelledby="attention-title"
    >
      <div className="flex items-center justify-between gap-3">
        <h2 id="attention-title" className="text-[15px] font-semibold">
          Needs attention
        </h2>
        {attention.length > 0 && (
          <span className="grid h-6 min-w-6 place-items-center rounded-full bg-bad/14 px-2 text-xs font-semibold text-bad num">
            {attention.length}
          </span>
        )}
      </div>

      {probeError && (
        <p role="alert" className="mt-2.5 rounded-xl bg-bad/10 px-3 py-2 text-xs text-bad">
          {probeError}
        </p>
      )}

      {attention.length === 0 ? (
        <div className="mt-3.5 flex flex-1 flex-col items-center justify-center gap-2 rounded-2xl border border-dashed border-line-2 px-4 py-7 text-center text-[12.5px] text-fg-3">
          <CheckCircle2 size={18} className="shrink-0 text-ok" />
          <p className="max-w-[260px]">All clear — no expiring accounts, low quotas or failed backups.</p>
        </div>
      ) : (
        <>
          <ul className="mt-3.5 flex flex-col gap-2.5">
            {visible.map((a) => {
              const tone = attentionTone(a.kind);
              const isExpired = a.kind === "account_expired";
              const isQuotaLow = a.kind === "quota_low";
              const isProviderDown = a.kind === "provider_down";
              const isBackup = a.kind === "backup_failed";
              const isProbing = Boolean(a.account_id && probingAccountId === a.account_id);
              const isProbed = Boolean(a.account_id && probedAccountIds?.has(a.account_id));
              const provider = a.provider ?? "gemini";
              const subtitle = [
                a.provider ? kindLabel(a.provider) : undefined,
                a.account_name && !a.message.includes(a.account_name) ? a.account_name : undefined,
                isExpired ? formatClock(a.ts_ms) : formatAgo(a.ts_ms),
              ]
                .filter(Boolean)
                .join(" · ");

              const cardClass = isExpired
                ? "border-bad/35 bg-bad/[0.06]"
                : "border-line bg-panel-2 hover:border-line-2";

              return (
                <li
                  key={`${a.ts_ms}-${a.kind}-${a.account_id ?? ""}-${a.message}`}
                  className={`flex items-center gap-3 rounded-2xl border p-3 transition-colors ${cardClass}`}
                >
                  <ProviderLogo
                    kind={provider}
                    name={a.provider ?? a.account_name ?? "OneBridge"}
                    profile={profileFor(a.provider)}
                    size={34}
                  />
                  <div className="min-w-0 flex-1">
                    <p className="flex items-center gap-1.5 text-[13px] leading-snug font-semibold text-fg">
                      <span
                        aria-hidden
                        className={`size-1.5 shrink-0 rounded-full ${
                          isExpired || tone === "bad" ? "bg-bad" : "bg-warn"
                        }`}
                      />
                      <span className="truncate">{a.message}</span>
                    </p>
                    <p className="mt-0.5 truncate text-xs text-fg-3">{subtitle}</p>
                  </div>

                  {isExpired && onRelogin && a.account_id ? (
                    <button
                      type="button"
                      onClick={(e) => onRelogin(a, e.currentTarget)}
                      className="inline-flex h-8 shrink-0 items-center rounded-[10px] bg-lime px-3 text-xs font-semibold text-ink transition-colors hover:bg-lime-hover"
                    >
                      Re-login
                    </button>
                  ) : isExpired ? (
                    <Link
                      to="/accounts"
                      className="inline-flex h-8 shrink-0 items-center rounded-[10px] bg-lime px-3 text-xs font-semibold text-ink transition-colors hover:bg-lime-hover"
                    >
                      Re-login
                    </Link>
                  ) : isQuotaLow && onProbe && a.account_id ? (
                    <button
                      type="button"
                      disabled={isProbing}
                      onClick={() => onProbe(a)}
                      className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-[10px] border border-line-2 bg-line-2/80 px-3 text-xs font-medium text-fg transition-colors hover:bg-line-3 disabled:opacity-60"
                    >
                      {isProbing ? (
                        <Loader2 size={12} className="animate-spin" />
                      ) : isProbed ? (
                        <Check size={12} className="text-ok" />
                      ) : null}
                      {isProbing ? "Probing…" : isProbed ? "Probed" : "Probe"}
                    </button>
                  ) : isProviderDown ? (
                    <Link
                      to="/providers"
                      className="inline-flex h-8 shrink-0 items-center rounded-[10px] border border-line-2 bg-line-2/80 px-3 text-xs font-medium text-fg transition-colors hover:bg-line-3"
                    >
                      Manage
                    </Link>
                  ) : (
                    <Link
                      to={isBackup ? "/settings" : "/accounts"}
                      className="inline-flex h-8 shrink-0 items-center rounded-[10px] border border-line-2 bg-line-2/80 px-3 text-xs font-medium text-fg transition-colors hover:bg-line-3"
                    >
                      View
                    </Link>
                  )}
                </li>
              );
            })}
          </ul>
          {attention.length > 4 && (
            <button
              type="button"
              onClick={() => setShowAll((v) => !v)}
              aria-expanded={showAll}
              className="mt-3 inline-flex h-8 items-center self-center rounded-[10px] px-3 text-xs font-medium text-fg-2 transition-colors hover:bg-panel-2 hover:text-fg"
            >
              {showAll ? "Show fewer" : `Show all ${attention.length}`}
            </button>
          )}
        </>
      )}
    </section>
  );
}
