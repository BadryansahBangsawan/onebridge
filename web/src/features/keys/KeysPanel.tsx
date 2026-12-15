import { useQuery } from "@tanstack/react-query";
import { KeyRound, ListFilter, Plus, RotateCw, Trash2 } from "lucide-react";
import { useState } from "react";
import type { ApiKey } from "../../lib/api";
import { formatAgo, formatDate, formatDateTime } from "../../lib/format";
import { keysQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
import { Empty, ErrorState, Skeleton } from "../../ui/States";
import { CreateKeyDialog } from "./CreateKeyDialog";
import { EditKeyAccessDialog } from "./EditKeyAccessDialog";
import { accessLabel } from "./ModelAccessField";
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

export function KeysPanel({
  hideHeaderCreate = false,
  onRequestCreate,
}: {
  hideHeaderCreate?: boolean;
  onRequestCreate?: () => void;
} = {}) {
  const keys = useQuery(keysQuery);
  const [creating, setCreating] = useState(false);
  const [rotating, setRotating] = useState<ApiKey | null>(null);
  const [revoking, setRevoking] = useState<ApiKey | null>(null);
  const [editing, setEditing] = useState<ApiKey | null>(null);
  const [showRevoked, setShowRevoked] = useState(false);
  const revokedCount = keys.data?.filter((k) => k.revoked_at_ms !== null).length ?? 0;
  const activeCount = (keys.data?.length ?? 0) - revokedCount;
  // Revoked keys stay listed for the record, folded away so the live keys come first.
  const shown = keys.data ? sortKeys(keys.data).filter((k) => showRevoked || k.revoked_at_ms === null) : [];
  const openCreate = onRequestCreate ?? (() => setCreating(true));

  const newKey = (
    <Button
      variant="primary"
      size="sm"
      onClick={openCreate}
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
          <h2 id="keys-title" className="text-[15.5px] font-semibold sm:text-base">
            Keys
          </h2>
          <p className="mt-0.5 hidden text-xs text-fg-3 sm:block">
            Each client gets its own key, so you can revoke one without breaking the others.
          </p>
        </div>
        {keys.data && keys.data.length > 0 && (
          <div className="flex shrink-0 items-center gap-3">
            <span className="hidden text-xs text-fg-3 num sm:inline">
              {activeCount} active{revokedCount > 0 ? ` · ${revokedCount} revoked` : ""}
            </span>
            {activeCount > 0 && !hideHeaderCreate && newKey}
          </div>
        )}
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
        <div className="px-3 pb-3 sm:px-[22px] sm:pb-[22px]">
          {activeCount === 0 && (
            <div className="flex flex-col items-start gap-3 rounded-[13px] border border-dashed border-line px-4 py-4 sm:flex-row sm:items-center sm:justify-between">
              <div>
                <p className="text-sm font-medium text-fg">No active API keys</p>
                <p className="mt-0.5 text-xs text-fg-3">
                  Every key was revoked. Clients need a new one to connect.
                </p>
              </div>
              {newKey}
            </div>
          )}
          <ul className="flex flex-col gap-2 empty:hidden" aria-label="API keys list">
            {shown.map((k) => {
              const revoked = k.revoked_at_ms !== null;
              const lastUsed = revoked
                ? `Revoked ${formatDate(k.revoked_at_ms as number)}`
                : k.last_used_at_ms
                  ? formatAgo(k.last_used_at_ms)
                  : "Never used";
              return (
                <li
                  key={k.id}
                  className={`flex flex-wrap items-center justify-between gap-3 rounded-[13px] border border-line bg-panel-2/60 px-3 py-2.5 transition-colors hover:border-line-2 sm:flex-nowrap ${
                    revoked ? "opacity-55" : ""
                  }`}
                >
                  <div className="flex min-w-0 flex-1 basis-full items-center gap-2.5 sm:basis-0">
                    <span
                      className={`grid size-[32px] shrink-0 place-items-center rounded-[10px] ${
                        revoked ? "bg-raise text-fg-3" : "bg-lime/12 text-lime"
                      }`}
                    >
                      <KeyRound size={14} />
                    </span>
                    <div className="min-w-0 flex-1">
                      <p className="truncate text-[13.5px] font-semibold text-fg" title={k.name}>
                        {k.name}
                      </p>
                      <p className="truncate text-[11.5px] text-fg-3">
                        <span className="font-mono num" title={`Created ${formatDate(k.created_at_ms)}`}>
                          ob_••••{k.id.slice(-4)}
                        </span>
                        <span aria-hidden> · </span>
                        <span>{accessLabel(k.allowed_models)}</span>
                      </p>
                    </div>
                  </div>

                  <div className="hidden flex-wrap items-center gap-1 sm:flex">
                    {k.scopes.map((scope, idx) => (
                      <span
                        key={`${scope.kind}-${"ref" in scope ? scope.ref : idx}`}
                        className="inline-flex h-5 items-center rounded-[6px] border border-line-2 bg-panel px-2 text-[11px] font-medium text-fg-2"
                      >
                        {scopeLabel(scope)}
                      </span>
                    ))}
                  </div>

                  {/* Phones: status and actions get their own line under the name. */}
                  <div className="flex w-full items-center justify-between gap-2.5 pl-[42px] sm:w-auto sm:shrink-0 sm:pl-0">
                    <div className="text-right text-xs text-fg-3 num">
                      {revoked ? (
                        <span>{lastUsed}</span>
                      ) : k.last_used_at_ms ? (
                        <time
                          dateTime={new Date(k.last_used_at_ms).toISOString()}
                          title={formatDateTime(k.last_used_at_ms)}
                        >
                          {lastUsed}
                        </time>
                      ) : (
                        "Never used"
                      )}
                    </div>
                    {!revoked && (
                      <div className="flex items-center gap-1.5">
                        <button
                          type="button"
                          onClick={() => setEditing(k)}
                          aria-label={`Edit model access for ${k.name}`}
                          title="Model access"
                          className="grid size-8 place-items-center rounded-[10px] border border-line bg-panel text-fg-2 transition-colors hover:border-line-3 hover:bg-raise hover:text-fg"
                        >
                          <ListFilter size={14} />
                        </button>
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
                          className="grid size-8 place-items-center rounded-[10px] border border-bad/25 bg-bad/10 text-bad transition-colors hover:border-bad/40 hover:bg-bad/18"
                        >
                          <Trash2 size={14} />
                        </button>
                      </div>
                    )}
                  </div>
                </li>
              );
            })}
          </ul>
          {revokedCount > 0 && (
            <button
              type="button"
              onClick={() => setShowRevoked((value) => !value)}
              aria-expanded={showRevoked}
              className="mt-2 rounded-[8px] px-1.5 py-1 text-xs font-medium text-fg-3 transition-colors hover:text-fg"
            >
              {showRevoked ? "Hide revoked" : `Show ${revokedCount} revoked`}
            </button>
          )}
        </div>
      )}

      {!onRequestCreate && <CreateKeyDialog open={creating} onClose={() => setCreating(false)} />}
      <RotateKeyDialog apiKey={rotating} onClose={() => setRotating(null)} />
      <RevokeKeyDialog apiKey={revoking} onClose={() => setRevoking(null)} />
      <EditKeyAccessDialog key={editing?.id ?? "closed"} apiKey={editing} onClose={() => setEditing(null)} />
    </section>
  );
}
