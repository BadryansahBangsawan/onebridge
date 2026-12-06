import { onlineManager } from "@tanstack/react-query";
import { WifiOff } from "lucide-react";
import { useSyncExternalStore } from "react";

/** TanStack Query pauses (not fails) queries while offline, so the page needs its own signal. */
export function OfflineBanner() {
  const online = useSyncExternalStore(
    (cb) => onlineManager.subscribe(cb),
    () => onlineManager.isOnline(),
  );
  if (online) return null;
  return (
    <div
      role="status"
      className="mb-4 flex items-center gap-2.5 rounded-2xl border border-warn/30 bg-warn/10 px-4 py-2.5 text-[13px] text-warn"
    >
      <WifiOff size={15} className="shrink-0" />
      You're offline. OneBridge data will refresh when the connection is back.
    </div>
  );
}
