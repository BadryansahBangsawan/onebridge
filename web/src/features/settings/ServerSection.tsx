import { useQuery } from "@tanstack/react-query";
import { Lock } from "lucide-react";
import type { ReactNode } from "react";
import type { AdminKeyOrigin, MasterKeySource, SystemInfoWithServer } from "../../lib/adminExtras";
import { settingQuery, systemQuery } from "../../lib/queries";
import { Pill } from "../../ui/Pill";
import { Skeleton } from "../../ui/States";
import { LoadError, Section } from "./Section";

const ADMIN_ORIGIN_LABEL: Record<AdminKeyOrigin, string> = {
  env: "from environment",
  config: "from config.env",
  cli: "from CLI flag",
  unset: "unset",
};

const MASTER_SOURCE_LABEL: Record<MasterKeySource, string> = {
  keychain: "macOS Keychain",
  file: "Key file",
};

export function ServerSection({ onOpenAgy }: { onOpenAgy?: () => void }) {
  const system = useQuery(systemQuery);
  const agy = useQuery(settingQuery("agy"));
  const server = (system.data as SystemInfoWithServer | undefined)?.server;

  return (
    <Section
      id="server"
      title="Server & runtime"
      description="Change these via environment variables or CLI flags and restart."
      headerAction={
        <div className="flex flex-wrap items-center gap-2">
          {agy.data && (
            <button
              type="button"
              onClick={onOpenAgy}
              disabled={!onOpenAgy}
              className={`inline-flex items-center gap-1.5 rounded-full border border-lime/25 bg-olive-tint px-2.5 py-1 text-xs font-medium text-fg-2 ${
                onOpenAgy ? "cursor-pointer hover:border-lime/45" : "cursor-default"
              }`}
            >
              <span>agy reserve:</span>
              <span className="font-semibold text-lime num">{agy.data.reserve_percent}%</span>
            </button>
          )}
          <span className="inline-flex items-center gap-1.5 rounded-full border border-line bg-raise px-2.5 py-1 text-xs font-medium text-fg-3">
            <Lock size={11} aria-hidden />
            Read-only · config.env
          </span>
        </div>
      }
    >
      {system.isPending && <Skeleton className="h-28" />}
      {system.isError && (
        <LoadError error={system.error} onRetry={() => system.refetch()} retrying={system.isFetching} />
      )}
      {system.data && !server && (
        <p className="text-[13px] text-fg-3">
          Server configuration details are not reported by this host version.
        </p>
      )}
      {server && (
        <dl className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
          <ReadOnlyTile label="Bind address">
            <span className="inline-flex min-w-0 items-baseline font-mono text-[13px] font-medium text-fg num">
              <span className="truncate" title={server.bind}>
                {server.bind}
              </span>
              <span className="text-fg-3">:</span>
              <span>{server.port}</span>
            </span>
          </ReadOnlyTile>

          <ReadOnlyTile label="Admin key">
            <span className="flex min-w-0 flex-wrap items-center gap-1.5">
              <Pill tone={server.admin_key_set ? "ok" : "neutral"}>
                {server.admin_key_set ? "Set" : "Not set"}
              </Pill>
              {server.admin_key_origin !== "unset" && (
                <span className="min-w-0 truncate text-xs text-fg-3">
                  {ADMIN_ORIGIN_LABEL[server.admin_key_origin] ?? server.admin_key_origin}
                </span>
              )}
            </span>
          </ReadOnlyTile>

          <ReadOnlyTile label={server.master_key_source === "file" ? "Master key file" : "Master key"}>
            <span
              className="block truncate font-mono text-[12.5px] font-medium text-fg num"
              title={server.master_key_file ?? MASTER_SOURCE_LABEL[server.master_key_source]}
            >
              {server.master_key_file || MASTER_SOURCE_LABEL[server.master_key_source]}
            </span>
          </ReadOnlyTile>
        </dl>
      )}
    </Section>
  );
}

function ReadOnlyTile({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-1.5 rounded-[13px] border border-line bg-panel-2/60 p-3">
      <dt className="flex items-center justify-between gap-2 text-[11.5px] font-medium text-fg-3">
        <span>{label}</span>
        <Lock size={11} aria-hidden className="shrink-0 text-fg-4" />
      </dt>
      <dd className="min-w-0 overflow-hidden">{children}</dd>
    </div>
  );
}
