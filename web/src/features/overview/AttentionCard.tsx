import { Link } from "@tanstack/react-router";
import { AlertTriangle, CheckCircle2, ChevronRight } from "lucide-react";
import type { Attention } from "../../lib/api";
import { formatAgo } from "../../lib/format";
import { Pill } from "../../ui/Pill";
import { ATTENTION_LABEL, attentionTone } from "./derive";

export function AttentionCard({ attention }: { attention: Attention[] }) {
  return (
    <section className="panel p-5" aria-labelledby="attention-title">
      <div className="flex items-center justify-between gap-3">
        <h2 id="attention-title" className="flex items-center gap-2 text-[15px] font-semibold">
          <AlertTriangle size={15} className={attention.length > 0 ? "text-warn" : "text-fg-3"} />
          Needs attention
        </h2>
        {attention.length > 0 && (
          <span className="rounded-full bg-warn/10 px-2 py-0.5 text-[11px] font-semibold text-warn num">
            {attention.length}
          </span>
        )}
      </div>

      {attention.length === 0 ? (
        <div className="mt-3 flex items-center gap-2.5 rounded-xl border border-dashed border-line-2 px-4 py-6 text-[12px] text-fg-3">
          <CheckCircle2 size={15} className="shrink-0 text-ok" />
          All clear — no expiring accounts, low quotas or failed backups.
        </div>
      ) : (
        <ul className="mt-2 flex flex-col">
          {attention.map((a) => {
            const tone = attentionTone(a.kind);
            const to = a.kind === "provider_down" ? "/providers" : "/accounts";
            return (
              <li key={`${a.ts_ms}-${a.kind}-${a.message}`} className="border-t border-line first:border-t-0">
                <Link
                  to={to}
                  className="group flex items-start gap-3 rounded-lg py-2.5 pr-1 hover:bg-panel-2/60"
                >
                  <Pill tone={tone} dot={false}>
                    {ATTENTION_LABEL[a.kind] ?? a.kind}
                  </Pill>
                  <div className="min-w-0 flex-1">
                    <p className="text-[12.5px] leading-snug">{a.message}</p>
                    <p className="mt-0.5 truncate text-[11px] text-fg-3">
                      {a.account_name ? `${a.account_name} · ` : a.provider ? `${a.provider} · ` : ""}
                      {formatAgo(a.ts_ms)}
                    </p>
                  </div>
                  <ChevronRight
                    size={14}
                    className="mt-1 shrink-0 text-fg-3 opacity-0 transition-opacity group-hover:opacity-100"
                  />
                </Link>
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}
