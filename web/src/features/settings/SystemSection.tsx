import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertCircle, CheckCircle2, Stethoscope } from "lucide-react";
import { useState } from "react";
import type { AdminKeyOrigin, MasterKeySource, SystemInfoWithServer } from "../../lib/adminExtras";
import type { AuthMode } from "../../lib/api";
import { systemQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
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

const ADMIN_ORIGIN_LABEL: Record<AdminKeyOrigin, string> = {
  env: "from environment",
  config: "from config.env",
  cli: "from CLI flag",
  unset: "Not set",
};

const MASTER_SOURCE_LABEL: Record<MasterKeySource, string> = {
  keychain: "macOS Keychain",
  file: "Key file",
};

export function useDoctorCheck() {
  const qc = useQueryClient();
  const [liveChecks, setLiveChecks] = useState<DoctorCheckItem[] | null>(null);
  const runDoctor = useMutation({
    mutationFn: () => settingsApi.runDoctor(),
    onSuccess: (res) => {
      setLiveChecks(res.checks);
      void qc.invalidateQueries({ queryKey: ["system"] });
    },
  });
  return { liveChecks, runDoctor };
}

export function SystemSection({
  liveChecks: externalChecks,
  doctorPending,
  doctorError,
  onDoctorRun,
}: {
  liveChecks?: DoctorCheckItem[] | null;
  doctorPending?: boolean;
  doctorError?: unknown;
  onDoctorRun?: () => void;
} = {}) {
  const { caps } = useShell();
  const system = useQuery(systemQuery);
  const internal = useDoctorCheck();

  const liveChecks = externalChecks !== undefined ? externalChecks : internal.liveChecks;
  const runPending = doctorPending ?? internal.runDoctor.isPending;
  const runError = doctorError !== undefined ? doctorError : internal.runDoctor.error;
  const triggerDoctor = onDoctorRun ?? (() => internal.runDoctor.mutate());

  const checks: DoctorCheckItem[] =
    liveChecks ?? (system.data?.doctor ?? []).map((c) => ({ name: c.check, ok: c.ok, detail: c.detail }));
  const failing = checks.filter((c) => !c.ok);
  const allOk = failing.length === 0;
  const server = (system.data as SystemInfoWithServer | undefined)?.server;

  const listenValue = server
    ? `${server.bind}:${server.port}`
    : caps.api_base.replace(/^https?:\/\//, "").replace(/\/.*$/, "");
  const isLoopback = server
    ? server.bind === "127.0.0.1" || server.bind === "::1"
    : listenValue.startsWith("127.0.0.1");
  const masterKeyValue = server
    ? server.master_key_file || MASTER_SOURCE_LABEL[server.master_key_source]
    : "—";
  const dashboardLoginValue = server
    ? server.admin_key_set
      ? `Set (${ADMIN_ORIGIN_LABEL[server.admin_key_origin] ?? server.admin_key_origin})`
      : "Not set"
    : AUTH[caps.auth];

  return (
    <div className="flex flex-col gap-4">
      {system.isPending && !liveChecks && <Skeleton className="h-14" />}
      {system.isError && !liveChecks && (
        <div className="panel p-5">
          <LoadError error={system.error} onRetry={() => system.refetch()} retrying={system.isFetching} />
        </div>
      )}

      {(system.data || liveChecks) && (
        <div
          role={allOk ? "status" : "alert"}
          className={`flex flex-wrap items-center justify-between gap-3 rounded-[18px] border px-5 py-4 ${
            allOk ? "border-ok/20 bg-[#0f1a12]" : "border-bad/30 bg-bad/10"
          }`}
        >
          <div className="flex min-w-0 flex-1 items-start gap-3">
            {allOk ? (
              <CheckCircle2 size={18} className="mt-0.5 shrink-0 text-ok" aria-hidden />
            ) : (
              <AlertCircle size={18} className="mt-0.5 shrink-0 text-bad" aria-hidden />
            )}
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-baseline gap-x-2.5 gap-y-1">
                <span className="text-[14px] font-semibold text-fg">
                  {allOk
                    ? "Everything is healthy"
                    : `${failing.length} ${failing.length === 1 ? "issue" : "issues"} found`}
                </span>
                {allOk && checks.length > 0 && (
                  <span className="text-[12.5px] text-fg-3">
                    {checks.length} {checks.length === 1 ? "check" : "checks"} passed.
                  </span>
                )}
              </div>
              {!allOk && (
                <ul className="mt-2 flex flex-col gap-1 text-xs text-fg-2">
                  {failing.map((c) => (
                    <li key={c.name} className="font-mono">
                      {c.name}: {c.detail}
                    </li>
                  ))}
                </ul>
              )}
            </div>
          </div>

          {!onDoctorRun && (
            <Button
              size="sm"
              variant="secondary"
              onClick={triggerDoctor}
              disabled={runPending}
              busy={runPending}
            >
              <Stethoscope size={14} className={runPending ? "animate-pulse" : ""} />
              {runPending ? "Running…" : "Run doctor"}
            </Button>
          )}
        </div>
      )}

      {runError != null && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3.5 py-2.5 text-xs text-bad">
          Doctor failed. {errorText(runError)}
        </p>
      )}

      <Section id="this-host" title="This host" description="Set in config.env; changes need a restart.">
        {system.isPending && <Skeleton className="h-44" />}
        {system.isError && (
          <LoadError error={system.error} onRetry={() => system.refetch()} retrying={system.isFetching} />
        )}
        {system.data && (
          <dl className="-mx-5 -mb-5 divide-y divide-line border-t border-line sm:-mx-[22px] sm:-mb-[22px]">
            <HostRow
              label="Version"
              value={`v${system.data.version} · up ${formatUptime(system.data.uptime_s)}`}
            />
            <HostRow
              label="Listens on"
              hint={
                isLoopback
                  ? "Only programs on this machine can connect."
                  : "Network interface serving OneBridge."
              }
              value={listenValue}
            />
            <HostRow
              label="Data folder"
              value={`${system.data.home} · ${formatBytes(system.data.db_size_bytes)}`}
            />
            <HostRow
              label="Secrets are sealed with"
              hint="The master key never leaves this machine."
              value={masterKeyValue}
            />
            <HostRow
              label="Dashboard login"
              hint="Admin key for opening this dashboard from another device."
              value={dashboardLoginValue}
            />
          </dl>
        )}
      </Section>
    </div>
  );
}

function HostRow({ label, hint, value }: { label: string; hint?: string; value: string }) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-3.5 sm:px-[22px]">
      <div className="min-w-0 flex-1">
        <dt className="text-[13.5px] font-medium text-fg">{label}</dt>
        {hint && <p className="mt-0.5 text-xs text-fg-3">{hint}</p>}
      </div>
      <dd className="max-w-full truncate font-mono text-[12.5px] text-fg-2 num" title={value}>
        {value}
      </dd>
    </div>
  );
}
