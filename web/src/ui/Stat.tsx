import type { ReactNode } from "react";

const TONE = {
  neutral: "text-fg",
  ok: "text-ok",
  warn: "text-warn",
  bad: "text-bad",
} as const;

/** Bento KPI tile: one big number, a label, and an optional footnote. */
export function Stat({
  label,
  value,
  hint,
  tone = "neutral",
  action,
}: {
  label: string;
  value: string;
  hint?: ReactNode;
  tone?: keyof typeof TONE;
  action?: ReactNode;
}) {
  return (
    <section className="panel flex flex-col gap-2 p-5">
      <div className="flex items-start justify-between gap-2">
        <p className="text-[12px] text-fg-3">{label}</p>
        {action}
      </div>
      <p className={`text-[28px] leading-none font-semibold tracking-[-0.02em] num ${TONE[tone]}`}>{value}</p>
      {hint && <p className="text-[11px] text-fg-3">{hint}</p>}
    </section>
  );
}
