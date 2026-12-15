import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertCircle,
  Check,
  CheckCircle2,
  Copy,
  ExternalLink,
  Loader2,
  RefreshCw,
  Stethoscope,
} from "lucide-react";
import { useEffect, useState } from "react";
import type { AdminKeyOrigin, MasterKeySource, SystemInfoWithServer } from "../../lib/adminExtras";
import { ApiError, type AuthMode, api, type UpdateStatus } from "../../lib/api";
import { formatAgo, formatDateTime } from "../../lib/format";
import { systemQuery, updateQuery } from "../../lib/queries";
import { useNow } from "../../lib/useNow";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { errorText, Skeleton } from "../../ui/States";
import { useCopy } from "../shell/clipboard";
import { useShell } from "../shell/ShellContext";
import { type DoctorCheckItem, settingsApi } from "./api";
import { doctorCheckName, formatBytes, formatUptime } from "./form";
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
                    <li key={c.name} title={c.name}>
                      {doctorCheckName(c.name)}: {c.detail}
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

      <UpdatesSection />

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
    <div className="flex flex-col gap-1.5 px-5 py-3.5 sm:flex-row sm:items-baseline sm:justify-between sm:gap-6 sm:px-[22px]">
      <div className="min-w-0 sm:max-w-[52%]">
        <dt className="text-[13.5px] font-medium text-fg">{label}</dt>
        {hint && <p className="mt-0.5 text-xs text-fg-3">{hint}</p>}
      </div>
      <dd
        className="min-w-0 flex-1 break-all font-mono text-[12.5px] text-fg-2 num sm:text-right"
        title={value}
      >
        {value}
      </dd>
    </div>
  );
}

const UPDATE_POLL_INTERVAL_MS = 2_000;
const UPDATE_POLL_TIMEOUT_MS = 180_000;

function isUpdateStatus(data: unknown): data is UpdateStatus {
  return (
    typeof data === "object" &&
    data !== null &&
    !Array.isArray(data) &&
    typeof (data as UpdateStatus).current === "string" &&
    typeof (data as UpdateStatus).has_update === "boolean"
  );
}

function UpdatesSection() {
  const { host } = useShell();
  const hostKey = host?.peerId ?? "";
  const qc = useQueryClient();
  const update = useQuery(updateQuery);
  const copyCmd = useCopy();

  const status = isUpdateStatus(update.data) ? update.data : null;
  const [confirmOpen, setConfirmOpen] = useState(false);
  const [pollSession, setPollSession] = useState<{ target: string; startedAt: number } | null>(null);
  const [pollPhase, setPollPhase] = useState<"downloading" | "restarting">("downloading");
  const [timedOutTarget, setTimedOutTarget] = useState<string | null>(null);
  const [updatedTo, setUpdatedTo] = useState<string | null>(null);
  const [checking, setChecking] = useState(false);
  const [refreshError, setRefreshError] = useState<unknown>(null);

  const now = useNow(status?.checked_at_ms != null && pollSession === null ? 60_000 : null);

  // Reset local update tracking when switching between local host and peers.
  // biome-ignore lint/correctness/useExhaustiveDependencies: reset per-host update UI state on host switch
  useEffect(() => {
    setConfirmOpen(false);
    setPollSession(null);
    setTimedOutTarget(null);
    setUpdatedTo(null);
    setRefreshError(null);
  }, [hostKey]);

  // Resume progress tracking if the server is already mid-update when this page opens.
  useEffect(() => {
    if (!status) return;
    if (
      (status.state === "downloading" || status.state === "restarting") &&
      status.latest &&
      status.current !== status.latest &&
      !pollSession &&
      !timedOutTarget &&
      updatedTo !== status.latest
    ) {
      setPollPhase(status.state);
      setPollSession({ target: status.latest, startedAt: Date.now() });
    }
  }, [status, pollSession, timedOutTarget, updatedTo]);

  useEffect(() => {
    if (!pollSession) return;
    let cancelled = false;
    let inFlight = false;
    const { target, startedAt } = pollSession;

    const finish = (next: UpdateStatus) => {
      setPollSession(null);
      setTimedOutTarget(null);
      setUpdatedTo(next.current);
      qc.setQueryData(["update"], next);
      void qc.invalidateQueries({ queryKey: ["system"] });
      void qc.invalidateQueries({ queryKey: ["update"] });
    };

    const pollOnce = async () => {
      if (cancelled || inFlight) return;
      inFlight = true;
      try {
        const next = await api.update.get();
        if (cancelled) return;
        if (next.current === target) {
          finish(next);
          return;
        }
        if (next.state === "failed") {
          setPollSession(null);
          setTimedOutTarget(null);
          qc.setQueryData(["update"], next);
          return;
        }
        if (next.state === "restarting" || next.state === "downloading") {
          setPollPhase(next.state);
        }
        if (Date.now() - startedAt >= UPDATE_POLL_TIMEOUT_MS) {
          setPollSession(null);
          setTimedOutTarget(target);
        }
      } catch (err) {
        if (cancelled) return;
        // Network and 5xx responses are expected while OneBridge restarts.
        const transient = !(err instanceof ApiError) || err.status === 0 || err.status >= 500;
        if (!transient) {
          setPollSession(null);
          qc.setQueryData(["update"], (prev: UpdateStatus | undefined) =>
            prev ? { ...prev, state: "failed", state_error: errorText(err) } : prev,
          );
          return;
        }
        if (Date.now() - startedAt >= UPDATE_POLL_TIMEOUT_MS) {
          setPollSession(null);
          setTimedOutTarget(target);
        }
      } finally {
        inFlight = false;
      }
    };

    const id = setInterval(() => {
      void pollOnce();
    }, UPDATE_POLL_INTERVAL_MS);

    return () => {
      cancelled = true;
      clearInterval(id);
    };
  }, [pollSession, qc]);

  async function handleCheckNow() {
    if (checking || pollSession !== null) return;
    setChecking(true);
    setRefreshError(null);
    try {
      const next = await api.update.get(true);
      setUpdatedTo(null);
      setTimedOutTarget(null);
      qc.setQueryData(["update"], next);
    } catch (err) {
      setRefreshError(err);
    } finally {
      setChecking(false);
    }
  }

  function handleRetryTimeout() {
    if (!timedOutTarget) return;
    const target = timedOutTarget;
    setTimedOutTarget(null);
    setPollPhase("restarting");
    setPollSession({ target, startedAt: Date.now() });
  }

  function handleRetryFailed() {
    if (status?.install?.supported && status.latest && status.has_update) {
      setConfirmOpen(true);
      return;
    }
    void handleCheckNow();
  }

  const targetVersion = status?.latest ?? "";
  const installSupported = status?.install?.supported ?? false;
  const installCommand = status?.install?.command ?? null;
  const installReason = status?.install?.reason ?? null;
  const isUpdating = pollSession !== null;
  const showCheckButton = status !== null && !isUpdating && !timedOutTarget;
  const quietCheckError = refreshError != null ? errorText(refreshError) : (status?.check_error ?? null);

  return (
    <Section
      id="updates"
      title="Updates"
      description="Release checks run automatically every 6 hours."
      headerAction={
        showCheckButton ? (
          <Button
            size="sm"
            variant="secondary"
            onClick={() => void handleCheckNow()}
            disabled={checking}
            busy={checking}
          >
            <RefreshCw size={13} className={checking ? "animate-spin" : ""} />
            {checking ? "Checking…" : "Check now"}
          </Button>
        ) : undefined
      }
    >
      {update.isPending && <Skeleton className="h-16" />}
      {update.isError && !status && (
        <LoadError error={update.error} onRetry={() => update.refetch()} retrying={update.isFetching} />
      )}
      {!update.isPending && !update.isError && !status && (
        <p className="text-xs text-fg-3">Update check isn&apos;t available on this host version.</p>
      )}

      {status && (
        <div className="flex flex-col gap-3">
          {updatedTo ? (
            <div
              role="status"
              className="flex flex-wrap items-center gap-2.5 rounded-xl border border-ok/25 bg-ok/10 px-3.5 py-2.5 text-[13px] text-ok"
            >
              <CheckCircle2 size={16} className="shrink-0" aria-hidden />
              <span className="font-medium">Updated to v{updatedTo}</span>
            </div>
          ) : timedOutTarget ? (
            <div
              role="alert"
              className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-bad/30 bg-bad/10 px-3.5 py-2.5 text-[13px] text-bad"
            >
              <p className="min-w-0 flex-1">
                Timed out after 3 minutes waiting for OneBridge to restart to v{timedOutTarget}. Check the
                service status and try again.
              </p>
              <Button size="sm" onClick={handleRetryTimeout}>
                Retry
              </Button>
            </div>
          ) : isUpdating ? (
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="flex min-w-0 flex-1 items-center gap-2.5">
                <Loader2 size={15} className="shrink-0 animate-spin text-lime" aria-hidden />
                <div className="min-w-0">
                  <p role="status" className="text-[13.5px] font-medium text-fg">
                    {pollPhase === "restarting" ? "Restarting…" : "Downloading…"}
                  </p>
                  {targetVersion && (
                    <p className="mt-0.5 text-xs text-fg-3">Updating OneBridge to v{targetVersion}</p>
                  )}
                </div>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                {status.release_url && (
                  <a
                    href={status.release_url}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="inline-flex h-8 items-center gap-1.5 rounded-[10px] px-2.5 text-xs font-medium text-fg-2 transition-colors hover:bg-panel-2 hover:text-fg"
                  >
                    Release notes
                    <ExternalLink size={12} />
                  </a>
                )}
                <Button variant="primary" size="sm" disabled busy>
                  Update now
                </Button>
              </div>
            </div>
          ) : status.state === "failed" ? (
            <div className="flex flex-col gap-3">
              {status.has_update && status.latest && (
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <p className="text-[13.5px] font-medium text-fg">OneBridge v{status.latest} available</p>
                  {status.release_url && (
                    <a
                      href={status.release_url}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="inline-flex items-center gap-1.5 text-xs font-medium text-fg-2 transition-colors hover:text-fg"
                    >
                      Release notes
                      <ExternalLink size={12} />
                    </a>
                  )}
                </div>
              )}
              <div
                role="alert"
                className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-bad/30 bg-bad/10 px-3.5 py-2.5 text-[13px] text-bad"
              >
                <p className="min-w-0 flex-1">{status.state_error || "The update attempt failed."}</p>
                <Button size="sm" onClick={handleRetryFailed}>
                  Retry
                </Button>
              </div>
            </div>
          ) : status.has_update && status.latest ? (
            <div className="flex flex-col gap-3">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="min-w-0 flex-1">
                  <p className="text-[13.5px] font-semibold text-fg">OneBridge v{status.latest} available</p>
                  <p className="mt-0.5 text-xs text-fg-3">
                    Running v{status.current}
                    {status.checked_at_ms !== null && (
                      <>
                        {" · Last checked "}
                        <time
                          dateTime={new Date(status.checked_at_ms).toISOString()}
                          title={formatDateTime(status.checked_at_ms)}
                        >
                          {formatAgo(status.checked_at_ms, now)}
                        </time>
                      </>
                    )}
                  </p>
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  {status.release_url && (
                    <a
                      href={status.release_url}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="inline-flex h-8 items-center gap-1.5 rounded-[10px] border border-line bg-panel-2 px-3 text-xs font-medium text-fg-2 transition-colors hover:border-line-2 hover:text-fg"
                    >
                      Release notes
                      <ExternalLink size={12} />
                    </a>
                  )}
                  {installSupported && (
                    <Button variant="primary" size="sm" onClick={() => setConfirmOpen(true)}>
                      Update now
                    </Button>
                  )}
                </div>
              </div>

              {!installSupported && (
                <div className="flex flex-col gap-2 rounded-xl border border-line-2 bg-panel-2/60 p-3">
                  <p className="text-xs text-fg-2">
                    In-dashboard update is unavailable{installReason ? `: ${installReason}` : "."}
                  </p>
                  {installCommand && (
                    <div className="flex items-start justify-between gap-2 rounded-[10px] border border-line-2 bg-well px-3 py-2">
                      <pre className="min-w-0 flex-1 whitespace-pre-wrap break-all font-mono text-xs leading-relaxed text-fg-2 num">
                        {installCommand}
                      </pre>
                      <Button
                        size="sm"
                        variant="secondary"
                        onClick={() => void copyCmd.copy(installCommand)}
                        aria-label="Copy install command"
                        className="shrink-0"
                      >
                        {copyCmd.state === "copied" ? (
                          <Check size={13} className="text-ok" />
                        ) : (
                          <Copy size={13} />
                        )}
                        {copyCmd.state === "copied" ? "Copied" : "Copy"}
                      </Button>
                    </div>
                  )}
                </div>
              )}
            </div>
          ) : (
            <div className="min-w-0">
              <p className="text-[13.5px] font-medium text-fg">
                {status.latest !== null
                  ? `You're on the latest version (v${status.current})`
                  : `Running OneBridge v${status.current}`}
              </p>
              {status.checked_at_ms !== null && (
                <p className="mt-0.5 text-xs text-fg-3">
                  Last checked{" "}
                  <time
                    dateTime={new Date(status.checked_at_ms).toISOString()}
                    title={formatDateTime(status.checked_at_ms)}
                  >
                    {formatAgo(status.checked_at_ms, now)}
                  </time>
                </p>
              )}
            </div>
          )}

          {quietCheckError && <p className="text-xs text-fg-3">Last check failed: {quietCheckError}</p>}
        </div>
      )}

      <ConfirmDialog
        open={confirmOpen}
        onClose={() => setConfirmOpen(false)}
        danger={false}
        title={`Update to v${targetVersion}`}
        confirmLabel="Update now"
        body={`Download v${targetVersion}, back up the database and restart OneBridge. Requests in progress are cut off during the restart.`}
        onConfirm={async () => {
          try {
            const res = await api.update.apply(targetVersion);
            setUpdatedTo(null);
            setTimedOutTarget(null);
            setRefreshError(null);
            setPollPhase(res.state === "restarting" ? "restarting" : "downloading");
            setPollSession({ target: res.to || targetVersion, startedAt: Date.now() });
          } catch (err) {
            void qc.invalidateQueries({ queryKey: ["update"] });
            throw err;
          }
        }}
      />
    </Section>
  );
}
