import { createFileRoute } from "@tanstack/react-router";
import { KeysPanel } from "../../features/keys/KeysPanel";
import { useShell } from "../../features/shell/ShellContext";
import type { AuthMode } from "../../lib/api";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";

export const Route = createFileRoute("/_app/settings")({ component: Settings });

const AUTH: Record<AuthMode, string> = {
  loopback: "Local (loopback)",
  session: "Admin key session",
  bearer: "Admin key header",
};

function Settings() {
  const { caps } = useShell();
  const rows: [string, string][] = [
    ["Version", caps.version],
    ["Endpoint", caps.api_base],
    ["Signed in via", AUTH[caps.auth]],
    [
      "Browser login",
      caps.browser_login ? "Available on this host" : "Not available (open the Mac dashboard)",
    ],
  ];
  return (
    <Page>
      <PageHeader title="Settings" />
      <div className="grid grid-cols-1 items-start gap-4 xl:grid-cols-[minmax(0,1fr)_360px]">
        <KeysPanel />
        <section className="panel p-[22px]" aria-labelledby="server-title">
          <h2 id="server-title" className="text-[15px] font-semibold">
            Server
          </h2>
          <dl className="mt-3 flex flex-col">
            {rows.map(([k, v]) => (
              <div
                key={k}
                className="flex items-baseline justify-between gap-4 border-t border-line py-2.5 first:border-t-0"
              >
                <dt className="shrink-0 text-[13px] text-fg-3">{k}</dt>
                <dd className="min-w-0 truncate text-right text-[13px] num" title={v}>
                  {v}
                </dd>
              </div>
            ))}
          </dl>
        </section>
      </div>
    </Page>
  );
}
