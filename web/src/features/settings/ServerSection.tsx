import { useQuery } from "@tanstack/react-query";
import { Lock } from "lucide-react";
import type { ReactNode } from "react";
import type { AdminKeyOrigin, MasterKeySource, SystemInfoWithServer } from "../../lib/adminExtras";
import { systemQuery } from "../../lib/queries";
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

export function ServerSection() {
  const system = useQuery(systemQuery);
  const server = (system.data as SystemInfoWithServer | undefined)?.server;

  return (
    <Section
      id="server"
      title="Server"
      description="Read-only. Change these in config.env, environment variables, or CLI flags and restart."
      headerAction={
        <span className="inline-flex items-center gap-1.5 rounded-full border border-line bg-raise px-2.5 py-1 text-xs font-medium text-fg-3">
          <Lock size={11} aria-hidden />
          Read-only
        </span>
      }
    >
      {system.isPending && <Skeleton className="h-36" />}
      {system.isError && (
        <LoadError error={system.error} onRetry={() => system.refetch()} retrying={system.isFetching} />
      )}
      {system.data && !server && (
        <p className="text-[13px] text-fg-3">
          Server configuration details are not reported by this host version.
        </p>
      )}
      {server && (
        <dl className="flex flex-col gap-3.5">
          <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-[minmax(0,1fr)_140px]">
            <ReadOnlyField label="Bind address">
              <span className="block truncate font-medium text-fg num" title={server.bind}>
                {server.bind}
              </span>
            </ReadOnlyField>
            <ReadOnlyField label="Port">
              <span className="block truncate font-medium text-fg num">{server.port}</span>
            </ReadOnlyField>
          </div>

          <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-2">
            <ReadOnlyField label="Admin key">
              <span className="flex min-w-0 items-center gap-2 overflow-hidden">
                <Pill tone={server.admin_key_set ? "ok" : "neutral"}>
                  {server.admin_key_set ? "Set" : "Not set"}
                </Pill>
                {server.admin_key_origin !== "unset" && (
                  <span className="min-w-0 truncate text-xs text-fg-3">
                    {ADMIN_ORIGIN_LABEL[server.admin_key_origin] ?? server.admin_key_origin}
                  </span>
                )}
              </span>
            </ReadOnlyField>

            <ReadOnlyField
              label={server.master_key_source === "file" ? "Master key file" : "Master key"}
              hint={
                server.master_key_source === "file" && server.master_key_file
                  ? MASTER_SOURCE_LABEL[server.master_key_source]
                  : undefined
              }
            >
              <span
                className="block truncate font-medium text-fg num"
                title={server.master_key_file ?? MASTER_SOURCE_LABEL[server.master_key_source]}
              >
                {server.master_key_file || MASTER_SOURCE_LABEL[server.master_key_source]}
              </span>
            </ReadOnlyField>
          </div>
        </dl>
      )}
    </Section>
  );
}

function ReadOnlyField({ label, hint, children }: { label: string; hint?: string; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-1.5">
      <dt className="flex items-center justify-between gap-2 text-[13px] font-medium text-fg-2">
        <span>{label}</span>
        {hint && <span className="text-[11px] font-normal text-fg-3">{hint}</span>}
      </dt>
      <dd className="flex min-h-10 min-w-0 items-center justify-between gap-2 overflow-hidden rounded-[12px] border border-line bg-panel-2 px-3.5 py-2 text-sm">
        <div className="min-w-0 flex-1 overflow-hidden">{children}</div>
        <Lock size={13} aria-hidden className="shrink-0 text-fg-4" />
      </dd>
    </div>
  );
}
