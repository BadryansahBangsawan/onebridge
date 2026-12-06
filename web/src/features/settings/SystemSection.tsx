import { useQuery } from "@tanstack/react-query";
import { CheckCircle2, RefreshCw, XCircle } from "lucide-react";
import type { AuthMode } from "../../lib/api";
import { formatAgo } from "../../lib/format";
import { systemQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
import { Pill } from "../../ui/Pill";
import { Skeleton } from "../../ui/States";
import { useShell } from "../shell/ShellContext";
import { formatBytes, formatUptime } from "./form";
import { LoadError, Section } from "./Section";

const AUTH: Record<AuthMode, string> = {
  loopback: "Local (loopback)",
  session: "Admin session",
  bearer: "Admin bearer",
};

export function SystemSection() {
  const { caps } = useShell();
  const system = useQuery(systemQuery);

  const allOk = system.data ? system.data.doctor.every((c) => c.ok) : true;
  const description = system.data ? `v${caps.version} · ${system.data.home}` : `v${caps.version}`;

  return (
    <Section
      id="system"
      title="System"
      description={description}
      headerAction={
        system.data ? (
          <Pill tone={allOk ? "ok" : "warn"}>{allOk ? "Up to date" : "Warnings"}</Pill>
        ) : undefined
      }
    >
      {system.isPending && <Skeleton className="h-44" />}
      {system.isError && (
        <LoadError error={system.error} onRetry={() => system.refetch()} retrying={system.isFetching} />
      )}
      {system.data && (
        <>
          <ul className="flex flex-col divide-y divide-line" aria-label="Doctor checks">
            {system.data.doctor.length === 0 ? (
              <li className="py-2 text-xs text-fg-3">No checks reported.</li>
            ) : (
              system.data.doctor.map((c) => (
                <li key={c.check} className="flex items-center justify-between gap-3 py-2.5 text-[13px]">
                  <span className="flex min-w-0 items-center gap-2 font-medium text-fg">
                    {c.ok ? (
                      <CheckCircle2 size={14} className="shrink-0 text-ok" />
                    ) : (
                      <XCircle size={14} className="shrink-0 text-bad" />
                    )}
                    <span className="truncate">{c.check}</span>
                  </span>
                  <span
                    className={`truncate text-right text-xs num ${c.ok ? "text-fg-3" : "text-bad"}`}
                    title={c.detail}
                  >
                    {c.detail}
                  </span>
                </li>
              ))
            )}
          </ul>

          <dl className="mt-3 flex flex-col divide-y divide-line border-t border-line text-xs">
            <div className="flex items-center justify-between gap-3 py-2">
              <dt className="text-fg-3">Database</dt>
              <dd className="text-fg-2 num">{formatBytes(system.data.db_size_bytes)}</dd>
            </div>
            <div className="flex items-center justify-between gap-3 py-2">
              <dt className="text-fg-3">Uptime</dt>
              <dd className="text-fg-2 num">{formatUptime(system.data.uptime_s)}</dd>
            </div>
            <div className="flex items-center justify-between gap-3 py-2">
              <dt className="text-fg-3">Auth</dt>
              <dd className="text-fg-2">{AUTH[caps.auth]}</dd>
            </div>
            <div className="flex items-center justify-between gap-3 py-2">
              <dt className="text-fg-3">Last backup</dt>
              <dd className="text-fg-2">
                {system.data.last_backup_ms ? formatAgo(system.data.last_backup_ms) : "Never"}
              </dd>
            </div>
          </dl>

          <div className="mt-4">
            <Button
              size="sm"
              onClick={() => void system.refetch()}
              disabled={system.isFetching}
              busy={system.isFetching}
            >
              <RefreshCw size={13} className={system.isFetching ? "animate-spin" : ""} />
              Run doctor
            </Button>
          </div>
        </>
      )}
    </Section>
  );
}
