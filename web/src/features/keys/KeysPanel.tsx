import { useQuery } from "@tanstack/react-query";
import { KeyRound, Plus, Trash2 } from "lucide-react";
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
      Create key
    </Button>
  );

  return (
    <section className="panel overflow-hidden" aria-labelledby="keys-title">
      <div className="flex items-start justify-between gap-3 px-5 pt-5 pb-3.5 sm:px-[22px]">
        <div className="min-w-0">
          <h2 id="keys-title" className="text-[15.5px] font-semibold">
            API keys
          </h2>
          <p className="mt-0.5 text-xs text-fg-3">
            Clients use these on <code className="text-fg-2">/v1</code> and{" "}
            <code className="text-fg-2">/p/:provider/v1</code>.
          </p>
        </div>
        {keys.data && keys.data.length > 0 && <div className="shrink-0">{newKey}</div>}
      </div>

      {keys.isPending && (
        <div
          className="flex flex-col gap-2 px-5 pb-5 sm:px-[22px]"
          role="status"
          aria-label="Loading API keys"
        >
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
        <div className="px-2 pb-2">
          <div className="hidden grid-cols-[minmax(0,1.4fr)_140px_110px_56px] gap-3 border-y border-line px-3.5 py-2 text-[11px] font-medium text-fg-3 sm:grid">
            <span>Name</span>
            <span>Scope</span>
            <span>Last used</span>
            <span className="text-right">Action</span>
          </div>
          <ul className="flex flex-col gap-0.5 pt-1">
            {sortKeys(keys.data).map((k) => {
              const revoked = k.revoked_at_ms !== null;
              return (
                <li
                  key={k.id}
                  className={`flex flex-wrap items-center gap-x-3 gap-y-2 rounded-[14px] px-3.5 py-2.5 transition-colors hover:bg-panel-2/70 sm:grid sm:grid-cols-[minmax(0,1.4fr)_140px_110px_56px] ${
                    revoked ? "opacity-55" : ""
                  }`}
                >
                  <div className="flex min-w-0 basis-full items-center gap-2.5 sm:basis-auto">
                    <span className="grid size-[30px] shrink-0 place-items-center rounded-[10px] border border-line bg-raise text-fg-2">
                      <KeyRound size={14} />
                    </span>
                    <div className="min-w-0 flex-1">
                      <p className="truncate text-[13.5px] font-semibold text-fg">{k.name}</p>
                      <p className="truncate text-[11.5px] text-fg-3 num">
                        ob_••••{k.id.slice(-4)} · created {formatDate(k.created_at_ms)}
                      </p>
                    </div>
                  </div>

                  <ul className="flex flex-wrap gap-1" aria-label="Scopes">
                    {k.scopes.map((s) => (
                      <li
                        key={scopeLabel(s)}
                        className="rounded-md border border-line-2 bg-panel-2 px-2 py-0.5 text-[11px] font-medium text-fg-2"
                      >
                        {scopeLabel(s)}
                      </li>
                    ))}
                  </ul>

                  <div className="text-xs text-fg-3">
                    {revoked ? (
                      <Pill tone="neutral">Revoked</Pill>
                    ) : k.last_used_at_ms ? (
                      <time
                        dateTime={new Date(k.last_used_at_ms).toISOString()}
                        title={formatDateTime(k.last_used_at_ms)}
                      >
                        {formatAgo(k.last_used_at_ms)}
                      </time>
                    ) : (
                      "Never used"
                    )}
                  </div>

                  <div className="flex justify-end">
                    {!revoked && (
                      <button
                        type="button"
                        onClick={() => setRevoking(k)}
                        aria-label={`Revoke ${k.name}`}
                        title="Revoke key"
                        className="grid size-8 place-items-center rounded-[9px] border border-bad/25 bg-bad/10 text-bad transition-colors hover:bg-bad/20"
                      >
                        <Trash2 size={13} />
                      </button>
                    )}
                  </div>
                </li>
              );
            })}
          </ul>
        </div>
      )}

      <CreateKeyDialog open={creating} onClose={() => setCreating(false)} />
      <RevokeKeyDialog apiKey={revoking} onClose={() => setRevoking(null)} />
    </section>
  );
}
