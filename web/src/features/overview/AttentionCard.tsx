import { Link } from "@tanstack/react-router";
import { CheckCircle2 } from "lucide-react";
import type { Attention } from "../../lib/api";
import { kindLabel } from "../../lib/entities";
import { formatAgo } from "../../lib/format";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { attentionTone } from "./derive";

function actionLabel(kind: string): string {
  if (kind === "account_expired") return "Log in";
  if (kind === "quota_low") return "Probe";
  if (kind === "provider_down") return "Check";
  return "View";
}

export function AttentionCard({ attention }: { attention: Attention[] }) {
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
          <span className="grid h-6 min-w-6 place-items-center rounded-full bg-bad/14 px-1.5 text-xs font-semibold text-bad num">
            {attention.length}
          </span>
        )}
      </div>

      {attention.length === 0 ? (
        <div className="mt-3.5 flex flex-1 flex-col items-center justify-center gap-2 rounded-2xl border border-dashed border-line-2 px-4 py-7 text-center text-[12.5px] text-fg-3">
          <CheckCircle2 size={18} className="shrink-0 text-ok" />
          <p className="max-w-[260px]">All clear — no expiring accounts, low quotas or failed backups.</p>
        </div>
      ) : (
        <ul className="mt-3.5 flex flex-col gap-2.5">
          {attention.slice(0, 5).map((a) => {
            const tone = attentionTone(a.kind);
            const to = a.kind === "provider_down" ? "/providers" : "/accounts";
            const provider = a.provider ?? "gemini";
            const subtitle = [
              a.provider ? kindLabel(a.provider) : undefined,
              a.account_name && !a.message.includes(a.account_name) ? a.account_name : undefined,
              formatAgo(a.ts_ms),
            ]
              .filter(Boolean)
              .join(" · ");

            return (
              <li key={`${a.ts_ms}-${a.kind}-${a.message}`}>
                <Link
                  to={to}
                  className="group flex items-center gap-3 rounded-2xl border border-line bg-panel-2 p-3 transition-colors hover:border-line-2 hover:bg-raise/70"
                >
                  <ProviderLogo
                    kind={provider}
                    name={a.provider ?? a.account_name ?? "OneBridge"}
                    size={36}
                  />
                  <div className="min-w-0 flex-1">
                    <p className="flex items-center gap-2 text-[13px] leading-snug font-semibold text-fg">
                      <span
                        aria-hidden
                        className={`size-1.5 shrink-0 rounded-full ${tone === "bad" ? "bg-bad" : "bg-warn"}`}
                      />
                      <span className="truncate">{a.message}</span>
                    </p>
                    <p className="mt-0.5 truncate text-xs text-fg-3">{subtitle}</p>
                  </div>
                  <span className="inline-flex h-8 shrink-0 items-center rounded-[10px] border border-line-2 bg-line-2/80 px-2.5 text-xs font-medium text-fg transition-colors group-hover:bg-line-3">
                    {actionLabel(a.kind)}
                  </span>
                </Link>
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}
