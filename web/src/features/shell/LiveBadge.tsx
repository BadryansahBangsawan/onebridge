import type { StreamStatus } from "../../lib/stream";
import { Pill, type Tone } from "../../ui/Pill";
import { useShell } from "./ShellContext";
import { streamLabel } from "./Sidebar";

const TONE: Record<StreamStatus, Tone> = {
  connecting: "ok",
  live: "ok",
  reconnecting: "warn",
  down: "bad",
};

export function LiveBadge({ label, className = "" }: { label?: string; className?: string } = {}) {
  const { stream } = useShell();
  const text = label ?? (stream === "connecting" ? "Live" : streamLabel(stream));
  return (
    <Pill tone={TONE[stream]} className={className}>
      {text}
    </Pill>
  );
}
