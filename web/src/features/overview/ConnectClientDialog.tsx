import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { BookOpen, Check, CheckCircle2, Copy } from "lucide-react";
import { useMemo, useState } from "react";
import { autoProfilesQuery, combosQuery, keysQuery, modelsQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { AnimatePresence, TabPanel } from "../../ui/motion";
import { Segmented } from "../../ui/Segmented";
import { useCopy } from "../shell/clipboard";
import { useShell } from "../shell/ShellContext";
import { apiOrigin, buildClientSnippets, type ClientTab, normalizeBase } from "./snippets";

export function ConnectClientDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { caps } = useShell();
  const keys = useQuery({ ...keysQuery, enabled: open });
  const combos = useQuery({ ...combosQuery, enabled: open });
  const autoProfiles = useQuery({ ...autoProfilesQuery, enabled: open });
  const models = useQuery({ ...modelsQuery, enabled: open });
  const [selectedKeyId, setSelectedKeyId] = useState<string>("");
  const [tab, setTab] = useState<ClientTab>("9router");
  const [showDocs, setShowDocs] = useState(false);
  const urlCopy = useCopy();
  const snippetCopy = useCopy();

  const activeKeys = useMemo(() => (keys.data ?? []).filter((k) => k.revoked_at_ms === null), [keys.data]);
  const selectedKey =
    activeKeys.find((k) => k.id === selectedKeyId) ??
    (activeKeys.length > 0 ? (activeKeys[0] ?? null) : null);

  const baseUrl = normalizeBase(caps.api_base);
  const origin = apiOrigin(baseUrl);

  const snippets = useMemo(
    () =>
      buildClientSnippets({
        apiBase: baseUrl,
        key: selectedKey,
        sampleCombo: combos.data?.[0]?.name,
        sampleAuto: autoProfiles.data?.[0]?.name,
        sampleModel: models.data?.[0]?.id,
      }),
    [autoProfiles.data, baseUrl, combos.data, models.data, selectedKey],
  );
  const activeSnippet = snippets.find((s) => s.id === tab) ?? snippets[0];

  const tabOptions = useMemo(() => snippets.map((s) => ({ value: s.id, label: s.label })), [snippets]);

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title="Connect a client"
      subtitle="Use one OpenAI-compatible base URL for all providers, combos, and auto profiles."
      width={620}
      footerLeft={
        <Button
          variant="secondary"
          onClick={() => setShowDocs((v) => !v)}
          aria-expanded={showDocs}
          className="h-10 rounded-[12px] bg-panel-2 px-4 text-[13px]"
        >
          <BookOpen size={15} />
          {showDocs ? "Hide API docs" : "Full API docs"}
        </Button>
      }
      footer={
        <Button variant="primary" onClick={onClose} className="h-10 rounded-[12px] px-6 text-[13.5px]">
          Done
        </Button>
      }
    >
      <div className="flex flex-col gap-4">
        <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-[1.55fr_1fr]">
          <div className="flex flex-col gap-1.5">
            <span className="text-xs font-medium text-fg-2">Unified Base URL</span>
            <div className="flex h-11 items-center justify-between gap-2 rounded-xl border border-line-2 bg-well pr-1.5 pl-3.5">
              <code className="min-w-0 flex-1 truncate text-[13px] text-fg num" title={baseUrl}>
                {baseUrl}
              </code>
              <button
                type="button"
                onClick={() => void urlCopy.copy(baseUrl)}
                aria-label="Copy Unified Base URL"
                className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg border border-line-3 bg-line-2 px-2.5 text-xs font-medium text-fg transition-colors hover:bg-raise"
              >
                {urlCopy.state === "copied" ? <Check size={13} className="text-ok" /> : <Copy size={13} />}
                <span aria-live="polite">{urlCopy.state === "copied" ? "Copied" : "Copy"}</span>
              </button>
            </div>
          </div>

          <div className="flex flex-col gap-1.5">
            <label htmlFor="connect-api-key" className="text-xs font-medium text-fg-2">
              API key
            </label>
            {activeKeys.length > 0 ? (
              <select
                id="connect-api-key"
                value={selectedKey?.id ?? ""}
                onChange={(e) => setSelectedKeyId(e.target.value)}
                className="h-11 w-full rounded-xl border border-line-2 bg-well px-3.5 text-[13px] text-fg focus:border-lime/50 focus:outline-none"
              >
                {activeKeys.map((k) => (
                  <option key={k.id} value={k.id}>
                    {k.name}
                  </option>
                ))}
              </select>
            ) : (
              <div className="flex h-11 items-center justify-between gap-2 rounded-xl border border-line-2 bg-well px-3.5 text-xs text-fg-3">
                <span>No keys yet</span>
                <Link to="/settings" onClick={onClose} className="font-semibold text-lime hover:underline">
                  Create key
                </Link>
              </div>
            )}
          </div>
        </div>

        <Segmented
          ariaLabel="Client snippet"
          surface="inset"
          fullWidth
          options={tabOptions}
          value={tab}
          onChange={setTab}
        />

        {activeSnippet && (
          <div className="rounded-xl border border-line-2 bg-well p-4">
            <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
              <p className="text-xs text-fg-3">{activeSnippet.caption}</p>
              <button
                type="button"
                onClick={() => void snippetCopy.copy(activeSnippet.code)}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-line-3 bg-panel-2 px-3 text-xs font-semibold text-lime transition-colors hover:border-lime/40 hover:bg-raise"
              >
                {snippetCopy.state === "copied" ? <Check size={13} /> : <Copy size={13} />}
                <span aria-live="polite">{snippetCopy.state === "copied" ? "Copied" : "Copy snippet"}</span>
              </button>
            </div>
            <AnimatePresence mode="wait">
              <TabPanel panelKey={activeSnippet.id}>
                <pre className="overflow-x-auto font-mono text-[12.5px] leading-6 text-fg/95 num">
                  {activeSnippet.code}
                </pre>
              </TabPanel>
            </AnimatePresence>
          </div>
        )}

        <div className="flex items-start gap-3 rounded-xl border border-ok/25 bg-ok/[0.07] px-4 py-3 text-[12.5px] text-fg-2">
          <CheckCircle2 size={17} className="mt-0.5 shrink-0 text-ok" />
          <p className="leading-relaxed">
            Legacy prefixes (<span className="font-mono text-fg">gsb/</span>,{" "}
            <span className="font-mono text-fg">fpi/</span>, <span className="font-mono text-fg">fp/</span>,{" "}
            <span className="font-mono text-fg">cmc/</span>, <span className="font-mono text-fg">ofm/</span>)
            automatically resolve on <span className="font-mono text-fg">/v1</span> — existing 9Router &amp;
            omp configs work without edits.
          </p>
        </div>

        {showDocs && (
          <div className="rounded-xl border border-line-2 bg-panel-2 p-4 text-xs">
            <p className="mb-2 font-semibold text-fg">OneBridge endpoints on this host</p>
            <dl className="grid gap-1.5 font-mono text-[11.5px] num">
              <div className="flex flex-wrap justify-between gap-2">
                <dt className="text-fg-3">Chat Completions</dt>
                <dd className="text-fg">POST {baseUrl}/chat/completions</dd>
              </div>
              <div className="flex flex-wrap justify-between gap-2">
                <dt className="text-fg-3">Responses API</dt>
                <dd className="text-fg">POST {baseUrl}/responses</dd>
              </div>
              <div className="flex flex-wrap justify-between gap-2">
                <dt className="text-fg-3">Models Catalog</dt>
                <dd className="text-fg">GET {baseUrl}/models</dd>
              </div>
              <div className="flex flex-wrap justify-between gap-2">
                <dt className="text-fg-3">Per-provider Compat</dt>
                <dd className="text-fg">{origin}/p/&lt;provider&gt;/v1</dd>
              </div>
              <div className="flex flex-wrap justify-between gap-2">
                <dt className="text-fg-3">MCP Streamable HTTP</dt>
                <dd className="text-fg">POST {origin}/mcp</dd>
              </div>
            </dl>
          </div>
        )}
      </div>
    </Dialog>
  );
}
