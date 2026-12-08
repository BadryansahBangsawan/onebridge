import { createFileRoute } from "@tanstack/react-router";
import { BookOpen, Check, Copy } from "lucide-react";
import { useState } from "react";
import { KeysPanel } from "../../features/keys/KeysPanel";
import { BenchSettingsSection } from "../../features/settings/BenchSettingsSection";
import { EgressSection } from "../../features/settings/EgressSection";
import { ImportSection } from "../../features/settings/ImportSection";
import { R2Section, TelegramSection } from "../../features/settings/NotificationsSection";
import { PeersSection } from "../../features/settings/PeersSection";
import { AgySection, RetentionSection } from "../../features/settings/RetentionSection";
import { ServerSection } from "../../features/settings/ServerSection";
import {
  PeersEgressOverviewCard,
  RetentionAlertsSummaryCard,
} from "../../features/settings/SettingsOverviewCards";
import { SystemSection } from "../../features/settings/SystemSection";
import { useCopy } from "../../features/shell/clipboard";
import { useShell } from "../../features/shell/ShellContext";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { easeOutExpo, motion, Reveal } from "../../ui/motion";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { Segmented } from "../../ui/Segmented";

export const Route = createFileRoute("/_app/settings")({ component: SettingsPage });

type SettingsTab = "access" | "peers" | "alerts" | "retention" | "system";

const SETTINGS_TABS = [
  { value: "access", label: "Access & Keys" },
  { value: "peers", label: "Peers & Egress" },
  { value: "alerts", label: "Alerts & R2 Backup" },
  { value: "retention", label: "Retention & Bench" },
  { value: "system", label: "System & Import" },
] as const;

export function SettingsPage() {
  const { caps } = useShell();
  const [tab, setTab] = useState<SettingsTab>("access");
  const [docsOpen, setDocsOpen] = useState(false);
  const { state: copyState, copy } = useCopy();

  const curlSnippet = `curl ${caps.api_base}/chat/completions \\
  -H "Authorization: Bearer $ONEBRIDGE_API_KEY" \\
  -H "Content-Type: application/json" \\
  -d '{"model":"auto/coding","messages":[{"role":"user","content":"Hello"}]}'`;

  return (
    <Page>
      <PageHeader
        title="Settings"
        actions={
          <>
            <Button variant="secondary" onClick={() => setDocsOpen(true)} className="hidden sm:inline-flex">
              <BookOpen size={15} />
              API docs & curl
            </Button>
            <Button
              variant="secondary"
              size="icon"
              onClick={() => setDocsOpen(true)}
              aria-label="API docs & curl"
              className="sm:hidden"
            >
              <BookOpen size={17} />
            </Button>
          </>
        }
      />

      <Reveal className="mb-4">
        <Segmented
          ariaLabel="Settings sections"
          value={tab}
          onChange={setTab}
          options={SETTINGS_TABS}
          className="w-full"
        />
      </Reveal>

      <motion.div
        key={tab}
        initial={{ opacity: 0, y: 8 }}
        animate={{ opacity: 1, y: 0 }}
        transition={{ duration: 0.22, ease: easeOutExpo }}
      >
        {tab === "access" && (
          <div className="grid grid-cols-1 items-start gap-4 xl:grid-cols-[minmax(0,1.55fr)_minmax(0,1fr)]">
            <div className="flex min-w-0 flex-col gap-4">
              <KeysPanel />
              <ServerSection onOpenAgy={() => setTab("retention")} />
              <PeersEgressOverviewCard onManagePeers={() => setTab("peers")} />
            </div>
            <div className="flex min-w-0 flex-col gap-4">
              <RetentionAlertsSummaryCard
                onOpenAlerts={() => setTab("alerts")}
                onOpenRetention={() => setTab("retention")}
              />
              <ImportSection />
              <SystemSection compact />
            </div>
          </div>
        )}

        {tab === "peers" && (
          <div className="grid grid-cols-1 items-start gap-4 xl:grid-cols-2">
            <PeersSection />
            <EgressSection />
          </div>
        )}

        {tab === "alerts" && (
          <div className="grid grid-cols-1 items-start gap-4 xl:grid-cols-2">
            <TelegramSection />
            <R2Section />
          </div>
        )}

        {tab === "retention" && (
          <div className="grid grid-cols-1 items-start gap-4 xl:grid-cols-2">
            <div className="flex min-w-0 flex-col gap-4">
              <RetentionSection />
              <AgySection />
            </div>
            <BenchSettingsSection />
          </div>
        )}

        {tab === "system" && (
          <div className="grid grid-cols-1 items-start gap-4 xl:grid-cols-[minmax(0,1.2fr)_minmax(0,1fr)]">
            <div className="flex min-w-0 flex-col gap-4">
              <SystemSection />
              <ServerSection onOpenAgy={() => setTab("retention")} />
            </div>
            <ImportSection />
          </div>
        )}
      </motion.div>

      <Dialog
        open={docsOpen}
        onClose={() => setDocsOpen(false)}
        title="API reference"
        subtitle="OpenAI-compatible endpoints served by this OneBridge host."
        width={600}
        footer={
          <Button
            variant="secondary"
            onClick={() => setDocsOpen(false)}
            className="h-10 rounded-[12px] bg-panel-2 px-4 text-sm"
          >
            Close
          </Button>
        }
      >
        <div className="flex flex-col gap-4">
          <dl className="flex flex-col gap-2 rounded-[14px] border border-line-2 bg-panel-2 p-3.5 text-[13px]">
            <div className="flex items-center justify-between gap-3">
              <dt className="text-fg-3">Base URL</dt>
              <dd className="truncate font-medium text-fg num">{caps.api_base}</dd>
            </div>
            <div className="flex items-center justify-between gap-3">
              <dt className="text-fg-3">Pool endpoint</dt>
              <dd className="truncate font-medium text-fg-2 num">/v1/chat/completions</dd>
            </div>
            <div className="flex items-center justify-between gap-3">
              <dt className="text-fg-3">Provider pinned</dt>
              <dd className="truncate font-medium text-fg-2 num">/p/:provider/v1/chat/completions</dd>
            </div>
            <div className="flex items-center justify-between gap-3">
              <dt className="text-fg-3">Responses API</dt>
              <dd className="truncate font-medium text-fg-2 num">/v1/responses</dd>
            </div>
            <div className="flex items-center justify-between gap-3">
              <dt className="text-fg-3">Model catalog</dt>
              <dd className="truncate font-medium text-fg-2 num">/v1/models</dd>
            </div>
            <div className="flex items-center justify-between gap-3">
              <dt className="text-fg-3">MCP server (Streamable HTTP)</dt>
              <dd className="truncate font-medium text-fg-2 num">/mcp</dd>
            </div>
          </dl>
          <p className="text-xs leading-relaxed text-fg-3">
            Keys with <code className="text-fg-2">mcp</code> access read-only MCP tools;{" "}
            <code className="text-fg-2">mcp:admin</code> adds account actions, catalog sync, combos and bench
            runs.
          </p>

          <div className="flex flex-col gap-2">
            <div className="flex items-center justify-between">
              <span className="text-[13px] font-medium text-fg-2">Quickstart example</span>
              <Button size="sm" onClick={() => copy(curlSnippet)}>
                {copyState === "copied" ? <Check size={13} className="text-ok" /> : <Copy size={13} />}
                {copyState === "copied" ? "Copied" : "Copy curl"}
              </Button>
            </div>
            <pre className="overflow-x-auto rounded-[14px] border border-line-2 bg-well p-3.5 text-xs leading-relaxed text-fg-2 num">
              {curlSnippet}
            </pre>
          </div>
        </div>
      </Dialog>
    </Page>
  );
}
