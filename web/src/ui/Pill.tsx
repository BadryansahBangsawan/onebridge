import type { ReactNode } from "react";

export type Tone = "ok" | "warn" | "bad" | "neutral";

const TONE: Record<Tone, string> = {
  ok: "bg-ok/12 text-ok",
  warn: "bg-warn/12 text-warn",
  bad: "bg-bad/12 text-bad",
  neutral: "bg-raise text-fg-2",
};

const DOT: Record<Tone, string> = { ok: "bg-ok", warn: "bg-warn", bad: "bg-bad", neutral: "bg-fg-3" };

export function Pill({
  tone = "neutral",
  dot = true,
  className = "",
  children,
}: {
  tone?: Tone;
  dot?: boolean;
  className?: string;
  children: ReactNode;
}) {
  return (
    <span
      className={`inline-flex h-6 items-center gap-1.5 rounded-full px-[9px] text-[12px] font-semibold whitespace-nowrap ${TONE[tone]} ${className}`}
    >
      {dot && <span aria-hidden className={`size-1.5 rounded-full ${DOT[tone]}`} />}
      {children}
    </span>
  );
}
