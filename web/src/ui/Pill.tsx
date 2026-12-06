import type { ReactNode } from "react";

export type Tone = "ok" | "warn" | "bad" | "neutral";

const TONE: Record<Tone, string> = {
  ok: "bg-ok/10 text-ok",
  warn: "bg-warn/10 text-warn",
  bad: "bg-bad/10 text-bad",
  neutral: "bg-raise text-fg-2",
};

const DOT: Record<Tone, string> = { ok: "bg-ok", warn: "bg-warn", bad: "bg-bad", neutral: "bg-fg-3" };

export function Pill({
  tone = "neutral",
  dot = true,
  children,
}: {
  tone?: Tone;
  dot?: boolean;
  children: ReactNode;
}) {
  return (
    <span
      className={`inline-flex h-[26px] items-center gap-[7px] rounded-full px-2.5 text-xs font-semibold whitespace-nowrap ${TONE[tone]}`}
    >
      {dot && <span aria-hidden className={`size-1.5 rounded-full ${DOT[tone]}`} />}
      {children}
    </span>
  );
}
