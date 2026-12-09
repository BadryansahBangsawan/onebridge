import { useQuery } from "@tanstack/react-query";
import { BookOpen, Check, Copy, Lock, Plus } from "lucide-react";
import { useState } from "react";
import { formatMs } from "../../lib/entities";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { errorText, Skeleton } from "../../ui/States";
import { useCopy } from "../shell/clipboard";
import { useShell } from "../shell/ShellContext";
import { latencyStatsQuery } from "./api";
import { CreateKeyDialog } from "./CreateKeyDialog";
import { KeysPanel } from "./KeysPanel";

export function KeysPage() {
  const { caps } = useShell();
  const [creating, setCreating] = useState(false);
  const [docsOpen, setDocsOpen] = useState(false);

  return (
    <Page>
      <PageHeader
        title="API keys"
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
            <Button variant="primary" onClick={() => setCreating(true)}>
              <Plus size={15} />
              Create key
            </Button>
          </>
        }
      />
      <p className="-mt-3 mb-5 text-[13px] text-fg-3">
        What your clients (omp, scripts) need to call OneBridge.
      </p>

      <div className="flex flex-col gap-4">
        <div className="grid grid-cols-1 gap-4 xl:grid-cols-[minmax(0,1fr)_400px]">
          <EndpointCard apiBase={caps.api_base} />
          <QuickTestCard apiBase={caps.api_base} />
        </div>

        <LatencySplitCard />

        <KeysPanel hideHeaderCreate onRequestCreate={() => setCreating(true)} />
      </div>

      <CreateKeyDialog open={creating} onClose={() => setCreating(false)} />
      <ApiDocsDialog open={docsOpen} onClose={() => setDocsOpen(false)} apiBase={caps.api_base} />
    </Page>
  );
}

function EndpointCard({ apiBase }: { apiBase: string }) {
  const { state, copy } = useCopy();

  return (
    <section className="panel p-5 sm:p-[22px]" aria-labelledby="endpoint-title">
      <h2 id="endpoint-title" className="text-[15.5px] font-semibold sm:text-base">
        Endpoint
      </h2>
      <p className="mt-1 text-[12.5px] text-fg-3">Paste this into omp or any OpenAI-compatible client.</p>

      <div className="mt-3.5 flex flex-col gap-2.5">
        <div className="flex min-h-[44px] items-center justify-between gap-2 rounded-[12px] border border-line-3 bg-well py-1 pr-1.5 pl-3.5">
          <code className="min-w-0 flex-1 truncate font-mono text-[13px] text-fg num" title={apiBase}>
            {apiBase}
          </code>
          <Button size="sm" variant="secondary" onClick={() => copy(apiBase)} className="h-9 rounded-[10px]">
            {state === "copied" ? (
              <Check size={14} className="text-ok" />
            ) : (
              <Copy size={14} className="text-fg-2" />
            )}
            <span aria-live="polite">{state === "copied" ? "Copied" : "Copy"}</span>
          </Button>
        </div>

        <p className="flex items-start gap-2 text-xs leading-relaxed text-fg-3">
          <Lock size={13} className="mt-0.5 shrink-0" aria-hidden />
          <span>
            Only programs on this machine can reach it. 127.0.0.1 means &quot;this computer&quot;, not a
            missing name.
          </span>
        </p>

        <div className="grid grid-cols-1 gap-2.5 pt-1.5 sm:grid-cols-3">
          <div className="flex flex-col gap-1 rounded-[12px] border border-elevated bg-well p-3">
            <span className="text-xs text-fg-3">All providers</span>
            <code className="font-mono text-[13px] text-fg num">/v1</code>
            <span className="text-[11.5px] text-fg-4">auto-picks a provider</span>
          </div>
          <div className="flex flex-col gap-1 rounded-[12px] border border-elevated bg-well p-3">
            <span className="text-xs text-fg-3">One provider</span>
            <code className="truncate font-mono text-[13px] text-fg num">/p/&lt;provider&gt;/v1</code>
            <span className="text-[11.5px] text-fg-4">skip routing</span>
          </div>
          <div className="flex flex-col gap-1 rounded-[12px] border border-elevated bg-well p-3">
            <span className="text-xs text-fg-3">Tools</span>
            <code className="font-mono text-[13px] text-fg num">/mcp</code>
            <span className="text-[11.5px] text-fg-4">MCP server</span>
          </div>
        </div>
      </div>
    </section>
  );
}

function QuickTestCard({ apiBase }: { apiBase: string }) {
  const { state, copy } = useCopy();
  const modelsUrl = `${apiBase.replace(/\/+$/, "")}/models`;
  const snippet = `curl ${modelsUrl} \\\n  -H "Authorization: Bearer $KEY"`;

  return (
    <section
      className="panel flex flex-col justify-between p-5 sm:p-[22px]"
      aria-labelledby="quick-test-title"
    >
      <div className="flex items-start justify-between gap-3">
        <div>
          <h2 id="quick-test-title" className="text-[15.5px] font-semibold sm:text-base">
            Quick test
          </h2>
          <p className="mt-1 text-[12.5px] text-fg-3">Run in a terminal on this machine.</p>
        </div>
        <Button size="sm" variant="secondary" onClick={() => copy(snippet)} aria-label="Copy quick test curl">
          {state === "copied" ? <Check size={13} className="text-ok" /> : <Copy size={13} />}
          <span aria-live="polite">{state === "copied" ? "Copied" : "Copy"}</span>
        </Button>
      </div>

      <pre className="mt-3.5 overflow-x-auto rounded-[12px] border border-elevated bg-well p-3.5 font-mono text-[11.5px] leading-relaxed text-fg-2 num">
        {snippet}
      </pre>
    </section>
  );
}

function LatencySplitCard() {
  const latency = useQuery(latencyStatsQuery(50));

  const data = latency.data;
  const n = data?.n ?? 0;
  const before = data?.before_provider_ms ?? 0;
  const provider = data?.provider_ms ?? 0;
  const after = data?.after_commit_ms ?? 0;
  const totalParts = Math.max(1, before + provider + after);

  const segments = [
    {
      label: "OneBridge, before the provider",
      value: data?.before_provider_ms,
      share: Math.max(4, Math.round((before / totalParts) * 100)),
      barClass: "bg-lime",
    },
    {
      label: "Provider, to first token",
      value: data?.provider_ms,
      share: Math.max(8, Math.round((provider / totalParts) * 100)),
      barClass: "bg-ring-off",
    },
    {
      label: "OneBridge, after",
      value: data?.after_commit_ms,
      share: Math.max(4, Math.round((after / totalParts) * 100)),
      barClass: "bg-lime",
    },
  ];

  return (
    <section className="panel p-5 sm:p-[22px]" aria-labelledby="latency-split-title">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h2 id="latency-split-title" className="text-[15.5px] font-semibold sm:text-base">
            Where the time goes
          </h2>
          <p className="mt-1 text-[12.5px] text-fg-3">
            {n > 0 && n < 50
              ? `Median first token of the last ${n} ${n === 1 ? "request" : "requests"}.`
              : "Median first token of the last 50 requests."}
          </p>
        </div>
        <span className="font-mono text-xl font-semibold text-fg num">
          {n > 0 && data?.ttft_ms != null ? formatMs(data.ttft_ms) : "—"}
        </span>
      </div>

      {latency.isPending && (
        <div className="mt-4" role="status" aria-label="Loading latency breakdown">
          <Skeleton className="h-16" />
        </div>
      )}

      {latency.isError && (
        <div role="alert" className="mt-4 flex flex-wrap items-center justify-between gap-3">
          <p className="text-[13px] text-fg-2">{errorText(latency.error)}</p>
          <Button
            size="sm"
            onClick={() => latency.refetch()}
            disabled={latency.isFetching}
            busy={latency.isFetching}
          >
            Retry
          </Button>
        </div>
      )}

      {data && n === 0 && (
        <div className="mt-4 rounded-[12px] border border-dashed border-line px-4 py-3.5">
          <p className="text-[13px] font-medium text-fg-2">No requests yet</p>
          <p className="mt-0.5 text-xs text-fg-3">
            Send a request through OneBridge to see how time splits between OneBridge and the provider.
          </p>
        </div>
      )}

      {data && n > 0 && (
        <div className="mt-4 flex flex-col gap-3 sm:flex-row sm:gap-2">
          {segments.map((seg) => (
            <div
              key={seg.label}
              style={{ flexGrow: seg.share }}
              className="flex min-w-0 flex-col gap-1.5 sm:basis-0 sm:min-w-[160px]"
            >
              <div className={`h-2.5 w-full rounded-[4px] ${seg.barClass}`} aria-hidden />
              <span className="text-xs text-fg-3">{seg.label}</span>
              <span className="font-mono text-sm font-medium text-fg num">
                {seg.value != null ? formatMs(seg.value) : "—"}
              </span>
            </div>
          ))}
        </div>
      )}
    </section>
  );
}

function ApiDocsDialog({ open, onClose, apiBase }: { open: boolean; onClose: () => void; apiBase: string }) {
  const { state: copyState, copy } = useCopy();
  const curlSnippet = `curl ${apiBase}/chat/completions \\
  -H "Authorization: Bearer $ONEBRIDGE_API_KEY" \\
  -H "Content-Type: application/json" \\
  -d '{"model":"auto/coding","messages":[{"role":"user","content":"Hello"}]}'`;

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title="API reference"
      subtitle="OpenAI-compatible endpoints served by this OneBridge host."
      width={600}
      footer={
        <Button variant="secondary" onClick={onClose} className="h-10 rounded-[12px] bg-panel-2 px-4 text-sm">
          Close
        </Button>
      }
    >
      <div className="flex flex-col gap-4">
        <dl className="flex flex-col gap-2 rounded-[14px] border border-line-2 bg-panel-2 p-3.5 text-[13px]">
          <div className="flex items-center justify-between gap-3">
            <dt className="text-fg-3">Base URL</dt>
            <dd className="truncate font-medium text-fg num">{apiBase}</dd>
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
  );
}
