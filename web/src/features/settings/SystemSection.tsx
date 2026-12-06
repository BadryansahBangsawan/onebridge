import { useQuery } from "@tanstack/react-query";
import { CheckCircle2, XCircle } from "lucide-react";
import type { ReactNode } from "react";
import type { AuthMode } from "../../lib/api";
import { formatAgo } from "../../lib/format";
import { systemQuery } from "../../lib/queries";
import { Skeleton } from "../../ui/States";
import { useShell } from "../shell/ShellContext";
import { formatBytes, formatUptime } from "./form";
import { LoadError, Section } from "./Section";

const AUTH: Record<AuthMode, string> = {
  loopback: "Local (loopback)",
  session: "Admin key session",
  bearer: "Admin key header",
};

export function SystemSection() {
  const { caps } = useShell();
  const system = useQuery(systemQuery);

  const rows: [string, ReactNode][] = [
    ["Version", caps.version],
    ["Endpoint", caps.api_base],
    ["Signed in via", AUTH[caps.auth]],
    [
      "Browser login",
      caps.browser_login ? "Available on this host" : "Not available (open the Mac dashboard)",
    ],
  ];
  if (system.data) {
    rows.push(
      ["Uptime", formatUptime(system.data.uptime_s)],
      ["Data folder", system.data.home],
      ["Database", formatBytes(system.data.db_size_bytes)],
      ["Last backup", system.data.last_backup_ms ? formatAgo(system.data.last_backup_ms) : "Never"],
    );
  }

  return (
    <Section
      id="system"
      title="System"
      description="What this host runs, where it keeps its data, and the checks OneBridge makes on itself."
    >
      {system.isPending && <Skeleton className="h-40" />}
      {system.isError && (
        <LoadError error={system.error} onRetry={() => system.refetch()} retrying={system.isFetching} />
      )}
      {system.data && (
        <>
          <dl className="flex flex-col">
            {rows.map(([k, v]) => (
              <div
                key={k}
                className="flex items-baseline justify-between gap-4 border-t border-line py-2.5 first:border-t-0"
              >
                <dt className="shrink-0 text-[13px] text-fg-3">{k}</dt>
                <dd className="min-w-0 truncate text-right text-[13px] num" title={String(v)}>
                  {v}
                </dd>
              </div>
            ))}
          </dl>

          <p className="mt-5 text-[13px] font-medium">Doctor</p>
          <ul className="mt-2 flex flex-col gap-1.5" aria-label="Doctor checks">
            {system.data.doctor.length === 0 ? (
              <li className="text-[13px] text-fg-3">No checks reported.</li>
            ) : (
              system.data.doctor.map((c) => (
                <li
                  key={c.check}
                  className="flex items-start gap-2 rounded-xl border border-line-2 bg-panel-2 px-3 py-2"
                >
                  {c.ok ? (
                    <CheckCircle2 size={15} className="mt-0.5 shrink-0 text-ok" />
                  ) : (
                    <XCircle size={15} className="mt-0.5 shrink-0 text-bad" />
                  )}
                  <div className="min-w-0 flex-1">
                    <p className="text-[13px] font-medium">{c.check}</p>
                    <p className="text-xs [overflow-wrap:anywhere] text-fg-3">{c.detail}</p>
                  </div>
                  <span className={`ml-auto shrink-0 text-xs font-semibold ${c.ok ? "text-ok" : "text-bad"}`}>
                    {c.ok ? "ok" : "fail"}
                  </span>
                </li>
              ))
            )}
          </ul>
        </>
      )}
    </Section>
  );
}
