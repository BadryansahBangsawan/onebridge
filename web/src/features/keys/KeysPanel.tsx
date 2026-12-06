import { useQuery } from "@tanstack/react-query";
import { KeyRound, Plus } from "lucide-react";
import { useState } from "react";
import type { ApiKey } from "../../lib/api";
import { formatAgo, formatDate, formatDateTime } from "../../lib/format";
import { keysQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
import { Pill } from "../../ui/Pill";
import { Empty, ErrorState, Skeleton } from "../../ui/States";
import { CreateKeyDialog } from "./CreateKeyDialog";
import { RevokeKeyDialog } from "./RevokeKeyDialog";
import { scopeLabel } from "./scopes";

function sortKeys(keys: ApiKey[]): ApiKey[] {
  return [...keys].sort(
    (a, b) =>
      Number(a.revoked_at_ms !== null) - Number(b.revoked_at_ms !== null) ||
      b.created_at_ms - a.created_at_ms,
  );
}

export function KeysPanel() {
  const keys = useQuery(keysQuery);
  const [creating, setCreating] = useState(false);
  const [revoking, setRevoking] = useState<ApiKey | null>(null);

  const newKey = (
    <Button variant="primary" size="sm" onClick={() => setCreating(true)}>
      <Plus size={14} />
      New key
    </Button>
  );

  return (
    <section className="panel" aria-labelledby="keys-title">
      <div className="flex items-center justify-between gap-3 px-[22px] pt-5 pb-3">
        <h2 id="keys-title" className="text-[15px] font-semibold">
          API keys
        </h2>
        {keys.data && keys.data.length > 0 && newKey}
      </div>

      {keys.isPending && (
        <div className="flex flex-col gap-2 px-[22px] pb-5" role="status" aria-label="Loading API keys">
          <Skeleton className="h-14" />
          <Skeleton className="h-14" />
          <Skeleton className="h-14" />
        </div>
      )}

      {keys.isError && (
        <ErrorState error={keys.error} onRetry={() => keys.refetch()} retrying={keys.isFetching} />
      )}

      {keys.data?.length === 0 && (
        <Empty icon={<KeyRound size={20} />} title="No API keys" action={newKey}>
          Clients need a key to call OneBridge. Each key can be limited to the pool, a group, or MCP.
        </Empty>
      )}

      {keys.data && keys.data.length > 0 && (
        <ul className="flex flex-col gap-0.5 px-2 pb-2">
          {sortKeys(keys.data).map((k) => {
            const revoked = k.revoked_at_ms !== null;
            return (
              <li
                key={k.id}
                className={`flex flex-wrap items-center gap-x-4 gap-y-2 rounded-2xl px-3.5 py-3 hover:bg-panel-2 ${revoked ? "opacity-60" : ""}`}
              >
                <div className="min-w-0 flex-1 basis-48 overflow-hidden">
                  <p className="truncate text-sm font-semibold">{k.name}</p>
                  <p className="mt-0.5 text-xs text-fg-3">
                    Created {formatDate(k.created_at_ms)} ·{" "}
                    {k.last_used_at_ms ? (
                      <time
                        dateTime={new Date(k.last_used_at_ms).toISOString()}
                        title={formatDateTime(k.last_used_at_ms)}
                      >
                        used {formatAgo(k.last_used_at_ms)}
                      </time>
                    ) : (
                      "never used"
                    )}
                  </p>
                </div>
                <ul className="flex flex-wrap gap-1.5" aria-label="Scopes">
                  {k.scopes.map((s) => (
                    <li
                      key={scopeLabel(s)}
                      className="rounded-lg border border-line-2 bg-panel-2 px-2 py-0.5 text-[11px] font-medium text-fg-2"
                    >
                      {scopeLabel(s)}
                    </li>
                  ))}
                </ul>
                <div className="flex w-[104px] justify-end">
                  {revoked ? (
                    <Pill tone="neutral">Revoked</Pill>
                  ) : (
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => setRevoking(k)}
                      aria-label={`Revoke ${k.name}`}
                    >
                      Revoke
                    </Button>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      )}

      <CreateKeyDialog open={creating} onClose={() => setCreating(false)} />
      <RevokeKeyDialog apiKey={revoking} onClose={() => setRevoking(null)} />
    </section>
  );
}
