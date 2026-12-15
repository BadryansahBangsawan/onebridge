import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, Copy, Play, RotateCcw, Trash2, X } from "lucide-react";
import { useState } from "react";
import type { ModelWithOverride } from "../../lib/adminExtras";
import {
  type Account,
  type AutoProfile,
  api,
  type Combo,
  type SystemPrompt,
  type UsageModel,
} from "../../lib/api";
import { accountTitle, formatMs, kindLabel } from "../../lib/entities";
import { formatAgo } from "../../lib/format";
import { formatPercent } from "../../lib/observe";
import { benchQuery } from "../../lib/queries";
import { useProviderProfile } from "../../lib/useProviderProfile";
import { Button } from "../../ui/Button";
import { easeOutExpo, motion } from "../../ui/motion";
import { Pill } from "../../ui/Pill";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { Segmented } from "../../ui/Segmented";
import { errorText } from "../../ui/States";
import { useCopy } from "../shell/clipboard";
import type { ModelTestResult } from "./api";
import { healthText } from "./catalog";
import { ModelOverride } from "./ModelOverride";
import { ModelPrompt } from "./ModelPrompt";
import { PROMPT_MODE_LABEL } from "./prompt";

export type InspectorMode = "test" | "prompt" | "override" | "bench";

const DEFAULT_TEST_PROMPT = "Say hello in one short sentence and confirm today's routing.";

export function ModelInspector({
  model,
  providerDisplay,
  providerKind,
  providerStrategy,
  accounts,
  usage,
  activePrompt,
  combos,
  autoProfiles,
  mode,
  onMode,
  testResult,
  testError,
  testing,
  onRunTest,
  onClose,
  onRemove,
  onRestore,
  restoring = false,
  onPromptDirtyChange,
}: {
  model: ModelWithOverride | null;
  providerDisplay: string;
  providerKind: string;
  providerStrategy?: string;
  accounts: Account[];
  usage?: UsageModel;
  activePrompt?: SystemPrompt | null;
  combos: Combo[];
  autoProfiles: AutoProfile[];
  mode: InspectorMode;
  onMode: (next: InspectorMode) => void;
  testResult: ModelTestResult | null;
  testError: unknown;
  testing: boolean;
  onRunTest: (modelId: string, opts?: { account_id?: string; prompt?: string }) => void;
  onClose?: () => void;
  /** Opens the page's remove confirmation for this model. */
  onRemove?: () => void;
  onRestore?: () => void;
  restoring?: boolean;
  onPromptDirtyChange?: (dirty: boolean) => void;
}) {
  const qc = useQueryClient();
  const { state: copyState, copy } = useCopy();
  const [testPrompt, setTestPrompt] = useState(DEFAULT_TEST_PROMPT);
  const [selectedAccount, setSelectedAccount] = useState("");
  const bench = useQuery({ ...benchQuery(model?.id), enabled: model !== null });
  const latestBench = bench.data?.[0];

  const runBench = useMutation({
    mutationFn: (modelId: string) => api.bench.run({ model: modelId }),
    onSuccess: () => void qc.invalidateQueries({ queryKey: ["bench"] }),
  });

  const providerProfile = useProviderProfile(model?.provider);

  if (!model) return null;

  const matchingRoutes: string[] = [];
  for (const c of combos) {
    if (c.steps.some((s) => s.model === model.id)) {
      matchingRoutes.push(`combo:${c.name}`);
    }
  }
  for (const a of autoProfiles) {
    if (a.candidates.some((cand) => cand.model === model.id)) {
      matchingRoutes.push(a.name);
    }
  }

  const servedAccount = testResult?.account_id
    ? accounts.find((a) => a.id === testResult.account_id)
    : undefined;
  const servedLabel = testResult?.account_name
    ? testResult.account_name
    : servedAccount
      ? accountTitle(servedAccount)
      : testResult?.account_id || "auto";

  const successTone =
    usage == null
      ? "text-fg"
      : usage.success_rate >= 0.95
        ? "text-ok"
        : usage.success_rate >= 0.8
          ? "text-warn"
          : "text-bad";

  const benchTone =
    latestBench == null ? "text-fg-3" : latestBench.score_total >= 86 ? "text-lime" : "text-fg";

  const autoLabel = providerStrategy ? `Account: Auto (${providerStrategy})` : "Account: Auto";

  return (
    <section className="panel flex h-full flex-col gap-4 p-5" aria-label={`Inspect ${model.id}`}>
      <div className="flex items-start justify-between gap-2.5">
        <div className="flex min-w-0 items-center gap-3">
          <ProviderLogo
            kind={providerKind}
            name={providerDisplay || kindLabel(model.provider)}
            profile={providerProfile}
            size={40}
          />
          <div className="min-w-0">
            <div className="flex items-center gap-1.5">
              <h2 className="truncate text-[16px] leading-tight font-semibold text-fg">
                {model.display || model.upstream_id}
              </h2>
              {model.overridden && (
                <span className="shrink-0 rounded-full border border-line-3 bg-raise px-1.5 py-px text-[10px] font-semibold uppercase tracking-wide text-fg-2">
                  Overridden
                </span>
              )}
            </div>
            <div className="mt-0.5 flex items-center gap-1.5">
              <p className="truncate font-mono text-[11.5px] text-fg-3 num" title={model.id}>
                {model.id}
              </p>
              <button
                type="button"
                onClick={() => copy(model.id)}
                aria-label="Copy model ID"
                title={copyState === "copied" ? "Copied" : "Copy model ID"}
                className="grid size-5 shrink-0 place-items-center rounded text-fg-3 transition-colors hover:bg-panel-2 hover:text-fg"
              >
                {copyState === "copied" ? <Check size={11} className="text-ok" /> : <Copy size={11} />}
              </button>
            </div>
          </div>
        </div>
        {onClose && (
          <button
            type="button"
            onClick={onClose}
            aria-label="Close inspector"
            className="grid size-7 shrink-0 place-items-center rounded-[9px] text-fg-3 transition-colors hover:bg-panel-2 hover:text-fg"
          >
            <X size={15} />
          </button>
        )}
      </div>

      <div className="grid grid-cols-3 gap-2">
        <MetricBox
          label="Bench"
          value={latestBench ? String(Math.round(latestBench.score_total)) : "—"}
          tone={benchTone}
        />
        <MetricBox label="TTFT p50" value={usage?.ttft_p50_ms != null ? formatMs(usage.ttft_p50_ms) : "—"} />
        <MetricBox
          label="Success"
          value={usage ? formatPercent(usage.success_rate) : "—"}
          tone={successTone}
        />
      </div>

      <Segmented
        surface="inset"
        size="sm"
        fullWidth
        ariaLabel="Model panel mode"
        value={mode}
        onChange={onMode}
        options={[
          { value: "test", label: "Test" },
          { value: "prompt", label: "Prompt" },
          { value: "override", label: "Override" },
          { value: "bench", label: "Bench" },
        ]}
      />

      <motion.div
        key={`${model.id}:${mode}`}
        initial={{ opacity: 0, y: 6 }}
        animate={{ opacity: 1, y: 0 }}
        transition={{ duration: 0.18, ease: easeOutExpo }}
        className="flex flex-1 flex-col gap-3.5"
      >
        {mode === "test" && (
          <div className="flex flex-1 flex-col gap-3.5">
            <div className="rounded-[16px] border border-line bg-panel-2 p-3">
              <label htmlFor="model-test-prompt" className="sr-only">
                Test prompt
              </label>
              <textarea
                id="model-test-prompt"
                rows={2}
                value={testPrompt}
                onChange={(e) => setTestPrompt(e.target.value)}
                placeholder={DEFAULT_TEST_PROMPT}
                className="w-full resize-none bg-transparent text-[13px] leading-relaxed text-fg placeholder:text-fg-3 focus:outline-none"
              />
              <div className="mt-2.5 flex items-center justify-between gap-2 border-t border-line pt-2.5">
                <label className="min-w-0 flex-1">
                  <span className="sr-only">Test account</span>
                  <select
                    aria-label="Test account"
                    value={selectedAccount}
                    onChange={(e) => setSelectedAccount(e.target.value)}
                    className="h-8 w-full max-w-[210px] truncate rounded-[9px] border border-line-2 bg-panel pl-2.5 pr-7 text-[12px] text-fg-2 focus:border-lime/50 focus:outline-none"
                  >
                    <option value="">{autoLabel}</option>
                    {accounts.map((acc) => (
                      <option key={acc.id} value={acc.id}>
                        Account: {accountTitle(acc)}
                      </option>
                    ))}
                  </select>
                </label>
                <Button
                  variant="primary"
                  size="sm"
                  onClick={() =>
                    onRunTest(model.id, {
                      account_id: selectedAccount || undefined,
                      prompt: testPrompt.trim() || undefined,
                    })
                  }
                  disabled={testing}
                  busy={testing}
                >
                  <Play size={12} />
                  {testing ? "Running…" : "Run"}
                </Button>
              </div>
            </div>

            {testError ? (
              <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-xs text-bad">
                {errorText(testError)}
              </p>
            ) : null}

            {testResult ? (
              <div className="rounded-[16px] border border-line bg-panel-2 p-3.5">
                <div className="flex items-center justify-between gap-2">
                  <span className="text-xs font-medium text-fg-3">Live answer</span>
                  <Pill tone={testResult.ok ? "ok" : "bad"}>
                    {testResult.ok ? "200 OK" : (testResult.error?.code ?? "Error")}
                  </Pill>
                </div>

                {testResult.ok && testResult.sample && (
                  <p className="mt-2.5 text-[13px] leading-relaxed text-fg">{testResult.sample}</p>
                )}
                {!testResult.ok && testResult.error && (
                  <p className="mt-2.5 rounded-xl border border-bad/25 bg-bad/10 px-3 py-2 text-xs text-bad">
                    {testResult.error.message}
                  </p>
                )}

                <div className="mt-3 grid grid-cols-3 gap-2">
                  <SubMetric
                    label="TTFT"
                    value={testResult.ttft_ms != null ? formatMs(testResult.ttft_ms) : "—"}
                  />
                  <SubMetric
                    label="Speed"
                    value={
                      testResult.tokens_per_s != null && Number.isFinite(testResult.tokens_per_s)
                        ? `${Math.round(testResult.tokens_per_s)} tok/s`
                        : "—"
                    }
                  />
                  <SubMetric label="Total" value={formatMs(testResult.latency_ms)} />
                </div>

                <div className="mt-3 flex items-center justify-between gap-2 border-t border-line pt-2.5 text-xs">
                  <span className="text-fg-3">Served by</span>
                  <span className="truncate font-medium text-fg">
                    {servedLabel} · {providerDisplay}
                  </span>
                </div>
              </div>
            ) : (
              <div className="rounded-[16px] border border-dashed border-line-2 px-4 py-6 text-center text-xs text-fg-3">
                Run a probe to measure live TTFT, latency and answer output for this model.
              </div>
            )}

            <dl className="mt-auto flex flex-col gap-2 border-t border-line pt-3 text-xs">
              <div className="flex items-center justify-between gap-3">
                <dt className="shrink-0 text-fg-3">Health</dt>
                <dd className="min-w-0 truncate text-right text-fg-2" title={healthText(model)}>
                  {healthText(model)}
                </dd>
              </div>
              <div className="flex items-center justify-between gap-3">
                <dt className="shrink-0 text-fg-3">Active system prompt</dt>
                <dd className="min-w-0 truncate text-right">
                  <button
                    type="button"
                    onClick={() => onMode("prompt")}
                    className={`font-medium transition-colors hover:underline ${
                      activePrompt?.enabled ? "text-[#60a5fa]" : "text-fg-3 hover:text-fg-2"
                    }`}
                  >
                    {activePrompt
                      ? `v${activePrompt.version} · ${PROMPT_MODE_LABEL[activePrompt.mode]}${activePrompt.enabled ? "" : " (off)"}`
                      : "None"}
                  </button>
                </dd>
              </div>
              <div className="flex items-center justify-between gap-3">
                <dt className="shrink-0 text-fg-3">Used in routing</dt>
                <dd
                  className="min-w-0 truncate text-right font-mono text-[11.5px] text-fg-2"
                  title={matchingRoutes.join(", ")}
                >
                  {matchingRoutes.length > 0 ? matchingRoutes.join(", ") : "Direct only"}
                </dd>
              </div>
            </dl>
          </div>
        )}

        {mode === "prompt" && (
          <ModelPrompt
            key={model.id}
            modelId={model.id}
            provider={model.provider}
            providerDisplay={providerDisplay}
            onDirtyChange={onPromptDirtyChange}
          />
        )}

        {mode === "override" && <ModelOverride key={model.id} model={model} />}

        {mode === "bench" && (
          <div className="flex flex-1 flex-col gap-3">
            <div className="flex items-center justify-between gap-2">
              <span className="text-xs font-medium text-fg-2">Recent runs</span>
              <Button
                size="sm"
                variant="primary"
                onClick={() => runBench.mutate(model.id)}
                disabled={runBench.isPending}
                busy={runBench.isPending}
              >
                <Play size={12} />
                {runBench.isPending ? "Queueing…" : "Run bench"}
              </Button>
            </div>
            {runBench.isSuccess && (
              <p role="status" className="rounded-xl bg-ok/10 px-3 py-2 text-xs text-ok">
                Queued {runBench.data.queued} {runBench.data.queued === 1 ? "run" : "runs"}.
              </p>
            )}
            {runBench.isError && (
              <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-xs text-bad">
                {errorText(runBench.error)}
              </p>
            )}

            {latestBench?.scores && (
              <div className="grid grid-cols-5 gap-1.5 rounded-[14px] border border-line bg-panel-2 p-2.5 text-center">
                {(
                  [
                    ["Tools", latestBench.scores.tools],
                    ["JSON", latestBench.scores.json],
                    ["Code", latestBench.scores.code],
                    ["Math", latestBench.scores.math],
                    ["Fmt", latestBench.scores.format],
                  ] as const
                ).map(([lbl, val]) => (
                  <div key={lbl} className="rounded-lg bg-panel px-1 py-1.5">
                    <p className="text-[10px] text-fg-3">{lbl}</p>
                    <p className="mt-0.5 text-xs font-semibold text-fg num">
                      {typeof val === "number" && Number.isFinite(val) ? Math.round(val) : "—"}
                    </p>
                  </div>
                ))}
              </div>
            )}

            {bench.data && bench.data.length > 0 ? (
              <ul className="flex flex-col gap-2">
                {bench.data.slice(0, 6).map((run) => (
                  <li
                    key={run.id}
                    className="flex items-center justify-between gap-2 rounded-[13px] border border-line bg-panel-2 px-3 py-2.5 text-xs"
                  >
                    <div className="min-w-0">
                      <p className="font-medium text-fg num">
                        {run.tokens_per_s > 0 ? `${run.tokens_per_s.toFixed(0)} tok/s` : "Bench run"}
                      </p>
                      <p className="text-[11px] text-fg-3">{formatAgo(run.started_ms)}</p>
                    </div>
                    <div className="text-right num">
                      <p className={`font-semibold ${run.score_total >= 86 ? "text-lime" : "text-fg"}`}>
                        {run.score_total.toFixed(0)}
                      </p>
                      <p className="text-[11px] text-fg-3">
                        {run.ttft_ms != null ? formatMs(run.ttft_ms) : "—"}
                      </p>
                    </div>
                  </li>
                ))}
              </ul>
            ) : (
              <p className="rounded-xl border border-dashed border-line-2 px-3 py-6 text-center text-xs text-fg-3">
                No bench runs recorded for this model yet.
              </p>
            )}
          </div>
        )}
      </motion.div>

      {model.removed
        ? onRestore && (
            <div className="flex items-center justify-between gap-3 rounded-xl bg-panel-2 px-3 py-2.5">
              <p className="min-w-0 text-xs text-fg-2">Removed. Not listed and not routed.</p>
              <Button size="sm" onClick={onRestore} disabled={restoring} busy={restoring}>
                <RotateCcw size={13} />
                {restoring ? "Restoring…" : "Restore"}
              </Button>
            </div>
          )
        : onRemove && (
            <div className="flex justify-end">
              <Button
                variant="ghost"
                size="sm"
                onClick={onRemove}
                className="text-fg-3 hover:bg-bad/10 hover:text-bad"
              >
                <Trash2 size={13} />
                Remove model
              </Button>
            </div>
          )}
    </section>
  );
}

function MetricBox({ label, value, tone = "text-fg" }: { label: string; value: string; tone?: string }) {
  return (
    <div className="rounded-[12px] border border-line bg-panel-2 p-3">
      <p className="text-[11px] text-fg-3">{label}</p>
      <p className={`mt-1 truncate text-[18px] leading-none font-semibold num ${tone}`}>{value}</p>
    </div>
  );
}

function SubMetric({ label, value }: { label: string; value: string }) {
  return (
    <div className="rounded-[10px] border border-line bg-panel px-2.5 py-2">
      <p className="text-[10.5px] text-fg-3">{label}</p>
      <p className="mt-0.5 truncate text-[13px] font-semibold text-fg num">{value}</p>
    </div>
  );
}
