import { RotateCw, ServerOff } from "lucide-react";
import { formatAgo, formatDateTime } from "../../lib/format";
import { useNow } from "../../lib/useNow";
import { Button } from "../../ui/Button";
import { errorText } from "../../ui/States";
import { useShell } from "./ShellContext";

/** Shown when the selected peer cannot be reached; the local host stays responsive and one click away. */
export function PeerDownBanner() {
  const { host, selectHost, retryHost } = useShell();
  const now = useNow(30_000);

  if (!host?.isPeer || !host.down) return null;

  const lastSeen = host.peer?.last_seen_ms ?? null;
  const detail = host.error ? errorText(host.error) : null;

  return (
    <div
      role="alert"
      className="mb-4 flex flex-col gap-3 rounded-2xl border border-bad/30 bg-bad/10 px-4 py-3 text-[13px] sm:flex-row sm:items-center sm:justify-between"
    >
      <div className="flex min-w-0 items-start gap-2.5">
        <ServerOff size={16} className="mt-0.5 shrink-0 text-bad" />
        <div className="min-w-0">
          <p className="font-semibold text-bad">{host.name} is unreachable</p>
          <p className="mt-0.5 text-xs text-fg-2">
            {lastSeen ? (
              <>
                Last healthy{" "}
                <time dateTime={new Date(lastSeen).toISOString()} title={formatDateTime(lastSeen)}>
                  {formatAgo(lastSeen, now)} ({formatDateTime(lastSeen)})
                </time>
              </>
            ) : (
              "Never reached since it was added."
            )}
            {detail ? ` · ${detail}` : ""}
          </p>
        </div>
      </div>
      <div className="flex shrink-0 flex-wrap items-center gap-2">
        {retryHost && (
          <Button
            size="sm"
            variant="secondary"
            onClick={retryHost}
            disabled={host.retrying}
            busy={host.retrying}
          >
            <RotateCw size={13} className={host.retrying ? "animate-spin" : ""} />
            {host.retrying ? "Retrying…" : "Retry"}
          </Button>
        )}
        {selectHost && (
          <Button size="sm" variant="ghost" onClick={() => selectHost(null)}>
            Switch to {host.localName}
          </Button>
        )}
      </div>
    </div>
  );
}
