import { createFileRoute } from "@tanstack/react-router";
import { BookOpen, Check, Copy } from "lucide-react";
import { useState } from "react";
import { KeysPanel } from "../../features/keys/KeysPanel";
import { EgressSection } from "../../features/settings/EgressSection";
import { ImportSection } from "../../features/settings/ImportSection";
import { R2Section, TelegramSection } from "../../features/settings/NotificationsSection";
import { PeersSection } from "../../features/settings/PeersSection";
import { AgySection, RetentionSection } from "../../features/settings/RetentionSection";
import { ServerSection } from "../../features/settings/ServerSection";
import { SystemSection } from "../../features/settings/SystemSection";
import { useCopy } from "../../features/shell/clipboard";
import { useShell } from "../../features/shell/ShellContext";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";

export const Route = createFileRoute("/_app/settings")({ component: Settings });

function Settings() {
  const { caps } = useShell();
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
              API docs
            </Button>
            <Button
              variant="secondary"
              size="icon"
              onClick={() => setDocsOpen(true)}
              aria-label="API docs"
              className="sm:hidden"
            >
              <BookOpen size={17} />
            </Button>
          </>
        }
      />
      <div className="grid grid-cols-1 items-start gap-4 xl:grid-cols-[minmax(0,1fr)_400px]">
        <div className="contents xl:flex xl:flex-col xl:gap-4">
          <div className="order-1 min-w-0 xl:order-none">
            <KeysPanel />
          </div>
          <div className="order-2 min-w-0 xl:order-none">
            <ServerSection />
          </div>
          <div className="order-5 min-w-0 xl:order-none">
            <EgressSection />
          </div>
          <div className="order-7 min-w-0 xl:order-none">
            <PeersSection />
          </div>
          <div className="order-9 min-w-0 xl:order-none">
            <R2Section />
          </div>
        </div>
        <div className="contents xl:flex xl:flex-col xl:gap-4">
          <div className="order-3 min-w-0 xl:order-none">
            <RetentionSection />
          </div>
          <div className="order-4 min-w-0 xl:order-none">
            <ImportSection />
          </div>
          <div className="order-6 min-w-0 xl:order-none">
            <SystemSection />
          </div>
          <div className="order-8 min-w-0 xl:order-none">
            <TelegramSection />
          </div>
          <div className="order-10 min-w-0 xl:order-none">
            <AgySection />
          </div>
        </div>
      </div>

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
