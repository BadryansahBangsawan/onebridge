import { useQuery } from "@tanstack/react-query";
import { KeyRound, Plus, RotateCw, Trash2 } from "lucide-react";
import { useState } from "react";
import type { ApiKey } from "../../lib/api";
import { formatAgo, formatDate, formatDateTime } from "../../lib/format";
import { keysQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
import { Pill } from "../../ui/Pill";
import { Empty, ErrorState, Skeleton } from "../../ui/States";
import { CreateKeyDialog } from "./CreateKeyDialog";
import { RevokeKeyDialog } from "./RevokeKeyDialog";
import { RotateKeyDialog } from "./RotateKeyDialog";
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
  const [rotating, setRotating] = useState<ApiKey | null>(null);
  const [revoking, setRevoking] = useState<ApiKey | null>(null);

  const newKey = (
    <Button
      variant="primary"
      size="sm"
      onClick={() => setCreating(true)}
      className="h-[30px] rounded-[9px] px-3 text-xs sm:h-[34px] sm:rounded-[10px] sm:px-3.5 sm:text-[13px]"
    >
      <Plus size={14} />
      <span className="sm:hidden">Create</span>
      <span className="hidden sm:inline">Create key</span>
    </Button>
  );

  return (
    <section className="panel overflow-hidden" aria-labelledby="keys-title">
      <div className="flex items-center justify-between gap-3 px-4 pt-4 pb-3 sm:items-start sm:px-[22px] sm:pt-[22px] sm:pb-3.5">
        <div className="min-w-0">
          <h2 id="keys-title" className="text-[15px] font-semibold sm:text-base">
            API keys
          </h2>
          <p className="mt-0.5 hidden text-xs text-fg-3 sm:block">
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
        <div className="px-2 pb-2 sm:px-3 sm:pb-3">
          <div className="hidden grid-cols-[minmax(0,1.4fr)_140px_110px_80px] gap-3 px-3 py-2 text-xs text-fg-3 sm:grid">
            <span>Name</span>
            <span>Scope</span>
            <span>Last used</span>
            <span className="sr-only">Action</span>
          </div>
          <ul className="flex flex-col gap-0.5">
            {sortKeys(keys.data).map((k) => {
              const revoked = k.revoked_at_ms !== null;
              const lastUsed = revoked
                ? "Revoked"
                : k.last_used_at_ms
                  ? formatAgo(k.last_used_at_ms)
                  : "Never used";
              return (
                <li
                  key={k.id}
                  className={`flex items-center justify-between gap-3 rounded-[14px] px-2.5 py-2 transition-colors hover:bg-panel-2/70 sm:grid sm:grid-cols-[minmax(0,1.4fr)_140px_110px_80px] sm:px-3 sm:py-2.5 ${
                    revoked ? "opacity-55" : ""
                  }`}
                >
                  <div className="flex min-w-0 flex-1 items-center gap-2.5">
                    <span className="grid size-[30px] shrink-0 place-items-center rounded-[9px] bg-raise text-lime">
                      <KeyRound size={14} />
                    </span>
                    <div className="min-w-0 flex-1">
                      <p className="truncate text-[13.5px] font-semibold text-fg">{k.name}</p>
                      <p
                        className="truncate text-xs text-fg-3 num"
                        title={`Created ${formatDate(k.created_at_ms)}`}
                      >
                        ob_••••{k.id.slice(-4)}
                        <span className="sm:hidden"> · {lastUsed}</span>
                      </p>
                    </div>
                  </div>

                  <p className="hidden truncate text-[13px] text-fg-2 sm:block">
                    {k.scopes.map(scopeLabel).join(", ")}
                  </p>

                  <div className="hidden text-xs text-fg-3 sm:block">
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

                  <div className="flex shrink-0 items-center justify-end gap-2">
                    {!revoked && (
                      <>
                        <button
                          type="button"
                          onClick={() => setRotating(k)}
                          aria-label={`Rotate ${k.name}`}
                          title="Rotate key"
                          className="grid size-8 place-items-center rounded-[10px] border border-line bg-panel text-fg-2 transition-colors hover:border-line-3 hover:bg-raise hover:text-fg"
                        >
                          <RotateCw size={14} />
                        </button>
                        <button
                          type="button"
                          onClick={() => setRevoking(k)}
                          aria-label={`Revoke ${k.name}`}
                          title="Revoke key"
                          className="grid size-8 place-items-center rounded-[10px] border border-line bg-panel text-bad transition-colors hover:border-bad/30 hover:bg-bad/12"
                        >
                          <Trash2 size={14} />
                        </button>
                      </>
                    )}
                  </div>
                </li>
              );
            })}
          </ul>
        </div>
      )}

      <CreateKeyDialog open={creating} onClose={() => setCreating(false)} />
      <RotateKeyDialog apiKey={rotating} onClose={() => setRotating(null)} />
      <RevokeKeyDialog apiKey={revoking} onClose={() => setRevoking(null)} />
    </section>
  );
}
