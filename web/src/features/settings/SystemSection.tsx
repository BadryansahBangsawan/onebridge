import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { CheckCircle2, Stethoscope, XCircle } from "lucide-react";
import { useState } from "react";
import type { AuthMode } from "../../lib/api";
import { formatAgo } from "../../lib/format";
import { systemQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
import { Pill } from "../../ui/Pill";
import { errorText, Skeleton } from "../../ui/States";
import { useShell } from "../shell/ShellContext";
import { type DoctorCheckItem, settingsApi } from "./api";
import { formatBytes, formatUptime } from "./form";
import { LoadError, Section } from "./Section";

const AUTH: Record<AuthMode, string> = {
  loopback: "Local (loopback)",
  session: "Admin session",
  bearer: "Admin bearer",
};

export function SystemSection({ compact = false }: { compact?: boolean }) {
  const { caps } = useShell();
  const qc = useQueryClient();
  const system = useQuery(systemQuery);
  const [liveChecks, setLiveChecks] = useState<DoctorCheckItem[] | null>(null);

  const runDoctor = useMutation({
    mutationFn: () => settingsApi.runDoctor(),
    onSuccess: (res) => {
      setLiveChecks(res.checks);
      void qc.invalidateQueries({ queryKey: ["system"] });
    },
  });

  const checks: DoctorCheckItem[] =
    liveChecks ?? (system.data?.doctor ?? []).map((c) => ({ name: c.check, ok: c.ok, detail: c.detail }));
  const allOk = checks.every((c) => c.ok);
  const description = system.data ? `v${caps.version} · ${system.data.home}` : `v${caps.version}`;

  return (
    <Section
      id="system"
      title="System & doctor"
      description={<span className="font-mono">{description}</span>}
      headerAction={
        system.data || liveChecks ? (
          <Pill tone={allOk ? "ok" : "warn"}>{allOk ? "All checks pass" : "Warnings"}</Pill>
        ) : undefined
      }
    >
      {system.isPending && !liveChecks && <Skeleton className="h-44" />}
      {system.isError && !liveChecks && (
        <LoadError error={system.error} onRetry={() => system.refetch()} retrying={system.isFetching} />
      )}
      {(system.data || liveChecks) && (
        <>
          <ul className="flex flex-col gap-2.5" aria-label="Doctor checks">
            {checks.length === 0 ? (
              <li className="py-1 text-xs text-fg-3">No checks reported.</li>
            ) : (
              checks.map((c) => (
                <li key={c.name} className="flex items-center justify-between gap-4 text-[13px]">
                  <span className="flex shrink-0 items-center gap-2 font-medium text-fg">
                    {c.ok ? (
                      <CheckCircle2 size={15} className="shrink-0 text-ok" />
                    ) : (
                      <XCircle size={15} className="shrink-0 text-bad" />
                    )}
                    <span>{c.name}</span>
                  </span>
                  <span
                    className={`min-w-0 truncate text-right font-mono text-xs num ${c.ok ? "text-fg-3" : "text-bad"}`}
                    title={c.detail}
                  >
                    {c.detail}
                  </span>
                </li>
              ))
            )}
          </ul>

          {!compact && system.data && (
            <dl className="mt-3.5 flex flex-col gap-2 border-t border-line pt-3 text-xs">
              <div className="flex items-center justify-between gap-3">
                <dt className="text-fg-3">Database</dt>
                <dd className="text-fg-2 num">{formatBytes(system.data.db_size_bytes)}</dd>
              </div>
              <div className="flex items-center justify-between gap-3">
                <dt className="text-fg-3">Uptime</dt>
                <dd className="text-fg-2 num">{formatUptime(system.data.uptime_s)}</dd>
              </div>
              <div className="flex items-center justify-between gap-3">
                <dt className="text-fg-3">Auth</dt>
                <dd className="text-fg-2">{AUTH[caps.auth]}</dd>
              </div>
              <div className="flex items-center justify-between gap-3">
                <dt className="text-fg-3">Last backup</dt>
                <dd className="text-fg-2">
                  {system.data.last_backup_ms ? formatAgo(system.data.last_backup_ms) : "Never"}
                </dd>
              </div>
            </dl>
          )}

          {runDoctor.isError && (
            <p role="alert" className="mt-3 rounded-xl bg-bad/10 px-3 py-2 text-xs text-bad">
              Doctor failed. {errorText(runDoctor.error)}
            </p>
          )}

          <div className="mt-4">
            <Button
              variant="secondary"
              className="h-9 w-full justify-center bg-panel-2 text-[13px]"
              onClick={() => runDoctor.mutate()}
              disabled={runDoctor.isPending}
              busy={runDoctor.isPending}
            >
              <Stethoscope size={15} className={runDoctor.isPending ? "animate-pulse" : ""} />
              {runDoctor.isPending ? "Running doctor…" : "Run doctor"}
            </Button>
          </div>
        </>
      )}
    </Section>
  );
}
