import type { StreamStatus } from "../../lib/stream";
import { Pill, type Tone } from "../../ui/Pill";
import { useShell } from "./ShellContext";
import { streamLabel } from "./Sidebar";

const TONE: Record<StreamStatus, Tone> = {
  connecting: "neutral",
  live: "ok",
  reconnecting: "warn",
  down: "bad",
};

export function LiveBadge({ label }: { label?: string } = {}) {
  const { stream } = useShell();
  return <Pill tone={TONE[stream]}>{label ?? streamLabel(stream)}</Pill>;
}
