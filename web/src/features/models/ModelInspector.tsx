import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowDown, ArrowUp, Check, GitBranch, GripVertical, Play, Plus, X } from "lucide-react";
import { useEffect, useState } from "react";
import type { ModelWithOverride } from "../../lib/adminExtras";
import { api, type Combo, type Model, type TestResult, type UsageModel } from "../../lib/api";
import { formatMs, kindLabel } from "../../lib/entities";
import { formatAgo } from "../../lib/format";
import { formatPercent } from "../../lib/observe";
import { benchQuery, combosQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
import { Pill } from "../../ui/Pill";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { Segmented } from "../../ui/Segmented";
import { errorText } from "../../ui/States";
import { addStep, comboStepModels, moveStep, removeStep } from "./combo";
import { ModelOverride } from "./ModelOverride";
import { ModelPrompt } from "./ModelPrompt";

export type InspectorMode = "test" | "prompt" | "bench" | "override";

export function ModelInspector({
  model,
  usage,
  models,
  mode,
  onMode,
  testResult,
  testError,
  testing,
  onRunTest,
  onNewCombo,
  onClose,
}: {
  model: ModelWithOverride | null;
  usage?: UsageModel;
  models: Model[];
  mode: InspectorMode;
  onMode: (next: InspectorMode) => void;
  testResult: TestResult | null;
  testError: unknown;
  testing: boolean;
  onRunTest: (modelId: string) => void;
  onNewCombo?: () => void;
  onClose?: () => void;
}) {
  const qc = useQueryClient();
  const bench = useQuery({ ...benchQuery(model?.id), enabled: model !== null });
  const latestBench = bench.data?.[0];
  const runBench = useMutation({
    mutationFn: (modelId: string) => api.bench.run({ model: modelId }),
    onSuccess: () => void qc.invalidateQueries({ queryKey: ["bench"] }),
  });

  return (
    <div className="flex h-full flex-col gap-4">
      {model ? (
        <section
          className={`panel flex flex-col gap-4 p-5 ${mode === "prompt" || mode === "override" ? "flex-1" : ""}`}
          aria-label={`Inspect ${model.id}`}
        >
          <div className="flex items-start justify-between gap-2.5">
            <div className="flex min-w-0 items-center gap-3">
              <ProviderLogo kind={model.provider} name={kindLabel(model.provider)} size={40} />
              <div className="min-w-0">
                <div className="flex items-center gap-1.5">
                  <h2 className="truncate text-base leading-tight font-semibold text-fg">
                    {model.display || model.upstream_id}
                  </h2>
                  {model.overridden && (
                    <span className="shrink-0 rounded-full border border-line-3 bg-raise px-1.5 py-px text-[10px] font-semibold uppercase tracking-wide text-fg-2">
                      Overridden
                    </span>
                  )}
                </div>
                <p className="mt-0.5 truncate text-xs text-fg-3 num" title={model.id}>
                  {model.id}
                </p>
              </div>
            </div>
            {onClose && (
              <button
                type="button"
                onClick={onClose}
                aria-label={mode === "override" ? "Close override editor" : "Close system prompt"}
                className="grid size-7 shrink-0 place-items-center rounded-[9px] text-fg-3 hover:bg-panel-2 hover:text-fg"
              >
                <X size={15} />
              </button>
            )}
          </div>

          <div className="grid grid-cols-3 gap-2">
            <MetricBox
              label="Bench"
              value={latestBench ? String(Math.round(latestBench.score_total)) : "—"}
              tone={latestBench ? "text-lime" : "text-fg"}
            />
            <MetricBox label="TTFT" value={usage?.ttft_p50_ms != null ? formatMs(usage.ttft_p50_ms) : "—"} />
            <MetricBox label="Success" value={usage ? formatPercent(usage.success_rate) : "—"} />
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
              { value: "prompt", label: "System prompt" },
              { value: "bench", label: "Bench" },
              { value: "override", label: "Override" },
            ]}
          />

          {mode === "test" && (
            <div className="flex flex-col gap-3">
              <div className="flex items-center justify-between gap-2">
                <span className="text-xs font-medium text-fg-2">Probe completion</span>
                {testResult && (
                  <Pill tone={testResult.ok ? "ok" : "bad"}>
                    {testResult.ok ? "200 OK" : (testResult.error?.code ?? "Error")}
                  </Pill>
                )}
              </div>

              <div className="rounded-2xl border border-line bg-panel-2 p-3">
                <p className="text-xs leading-relaxed text-fg-2">
                  Sends a short test prompt through OneBridge and measures first-token latency and response.
                </p>
                <div className="mt-3 flex items-center justify-between gap-2">
                  <span className="text-[11px] text-fg-3">Account: auto</span>
                  <Button
                    variant="primary"
                    size="sm"
                    onClick={() => onRunTest(model.id)}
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

              {testResult && (
                <div className="flex flex-col gap-3">
                  {testResult.ok && testResult.sample && (
                    <div>
                      <p className="mb-1 text-[11px] font-medium text-fg-3">Answer</p>
                      <p className="rounded-xl border border-line bg-well px-3 py-2 text-xs leading-relaxed text-fg-2">
                        {testResult.sample}
                      </p>
                    </div>
                  )}
                  {!testResult.ok && testResult.error && (
                    <p className="rounded-xl border border-bad/30 bg-bad/10 px-3 py-2 text-xs text-bad">
                      {testResult.error.message}
                    </p>
                  )}
                  <div className="grid grid-cols-3 gap-2">
                    <MetricBox
                      label="TTFT"
                      value={testResult.ttft_ms != null ? formatMs(testResult.ttft_ms) : "—"}
                    />
                    <MetricBox label="Total" value={formatMs(testResult.latency_ms)} />
                    <MetricBox label="Account" value={testResult.account_id || "auto"} />
                  </div>
                </div>
              )}
            </div>
          )}

          {mode === "prompt" && <ModelPrompt modelId={model.id} />}

          {mode === "bench" && (
            <div className="flex flex-col gap-2.5">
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
              {bench.data && bench.data.length > 0 ? (
                <ul className="flex flex-col gap-2">
                  {bench.data.slice(0, 4).map((run) => (
                    <li
                      key={run.id}
                      className="flex items-center justify-between gap-2 rounded-xl border border-line bg-panel-2 px-3 py-2 text-xs"
                    >
                      <div className="min-w-0">
                        <p className="font-medium text-fg">
                          {run.tokens_per_s > 0 ? `${run.tokens_per_s.toFixed(0)} tok/s` : "Bench run"}
                        </p>
                        <p className="text-[11px] text-fg-3">{formatAgo(run.started_ms)}</p>
                      </div>
                      <div className="text-right num">
                        <p className="font-semibold text-lime">{run.score_total.toFixed(0)}</p>
                        <p className="text-[11px] text-fg-3">
                          {run.ttft_ms != null ? formatMs(run.ttft_ms) : "—"}
                        </p>
                      </div>
                    </li>
                  ))}
                </ul>
              ) : (
                <p className="rounded-xl border border-dashed border-line-2 px-3 py-5 text-center text-xs text-fg-3">
                  No bench runs recorded for this model yet.
                </p>
              )}
            </div>
          )}
          {mode === "override" && <ModelOverride key={model.id} model={model} />}
        </section>
      ) : null}

      {mode !== "prompt" && mode !== "override" && <QuickComboCard models={models} onNewCombo={onNewCombo} />}
    </div>
  );
}

function QuickComboCard({ models, onNewCombo }: { models: Model[]; onNewCombo?: () => void }) {
  const combos = useQuery(combosQuery);
  const qc = useQueryClient();
  const list = combos.data ?? [];
  const [selectedName, setSelectedName] = useState<string>("");

  useEffect(() => {
    if (list.length > 0 && !list.some((c) => c.name === selectedName)) {
      setSelectedName(list[0]?.name ?? "");
    }
  }, [list, selectedName]);

  const active: Combo | undefined = list.find((c) => c.name === selectedName) ?? list[0];
  const [steps, setSteps] = useState<string[]>([]);
  const [pick, setPick] = useState("");

  useEffect(() => {
    if (active) setSteps(comboStepModels(active));
  }, [active]);

  const save = useMutation({
    mutationFn: () => {
      if (!active) throw new Error("No combo selected");
      return api.combos.put(active.name, {
        mode: active.mode,
        stickiness: active.stickiness,
        steps,
      });
    },
    onSuccess: () => qc.invalidateQueries({ queryKey: ["combos"] }),
  });

  if (list.length === 0) {
    return (
      <section className="panel flex flex-col gap-3 p-5" aria-label="Combo editor">
        <div>
          <h3 className="text-[15px] font-semibold">Combo</h3>
          <p className="mt-0.5 text-xs text-fg-3">
            Chain fallback models for quota, rate limit or upstream errors.
          </p>
        </div>
        {onNewCombo && (
          <Button size="sm" variant="secondary" onClick={onNewCombo} className="w-fit">
            <Plus size={13} />
            New combo
          </Button>
        )}
      </section>
    );
  }

  return (
    <section className="panel flex flex-1 flex-col gap-3.5 p-[22px]" aria-label="Combo editor">
      <div>
        <h3 className="text-base font-semibold">Combo</h3>
        <p className="mt-0.5 text-xs text-fg-3">
          Next step on quota, rate limit, capacity or upstream errors.
        </p>
      </div>

      <label className="relative flex items-center">
        <GitBranch size={14} className="pointer-events-none absolute left-3 text-lime" />
        <select
          aria-label="Choose combo"
          value={active?.name ?? ""}
          onChange={(e) => setSelectedName(e.target.value)}
          className="h-10 w-full rounded-[12px] border border-line-2 bg-panel-2 pr-8 pl-9 text-[13px] font-medium text-fg focus:border-lime focus:outline-none num"
        >
          {list.map((c) => (
            <option key={c.name} value={c.name}>
              combo:{c.name}
            </option>
          ))}
        </select>
      </label>

      <ol className="flex flex-col gap-2">
        {steps.map((stepId, i) => {
          const prov = stepId.split("/")[0] ?? "gemini";
          const shortName = stepId.includes("/") ? stepId.slice(stepId.indexOf("/") + 1) : stepId;
          return (
            <li
              key={stepId}
              className="group flex h-[46px] items-center gap-2.5 rounded-[13px] bg-panel-2 px-3 text-xs"
            >
              <GripVertical size={14} className="shrink-0 text-fg-4" aria-hidden />
              <span className="w-3 shrink-0 text-fg-3 num">{i + 1}</span>
              <ProviderLogo kind={prov} name={kindLabel(prov)} size={24} />
              <span className="min-w-0 flex-1 truncate text-[13px] font-medium text-fg num" title={stepId}>
                {shortName}
              </span>
              <div className="flex shrink-0 items-center gap-0.5">
                <button
                  type="button"
                  aria-label={`Move ${stepId} up`}
                  disabled={i === 0}
                  onClick={() => setSteps((s) => moveStep(s, i, -1))}
                  className="hidden size-6 place-items-center rounded-md text-fg-3 hover:bg-raise hover:text-fg disabled:opacity-30 group-hover:grid"
                >
                  <ArrowUp size={12} />
                </button>
                <button
                  type="button"
                  aria-label={`Move ${stepId} down`}
                  disabled={i === steps.length - 1}
                  onClick={() => setSteps((s) => moveStep(s, i, 1))}
                  className="hidden size-6 place-items-center rounded-md text-fg-3 hover:bg-raise hover:text-fg disabled:opacity-30 group-hover:grid"
                >
                  <ArrowDown size={12} />
                </button>
                <button
                  type="button"
                  aria-label={`Remove ${stepId}`}
                  onClick={() => setSteps((s) => removeStep(s, i))}
                  className="grid size-6 place-items-center rounded-md text-fg-3 hover:bg-bad/15 hover:text-bad"
                >
                  <X size={14} />
                </button>
              </div>
            </li>
          );
        })}
      </ol>

      <div className="flex gap-1.5">
        <select
          aria-label="Add model to combo"
          value={pick}
          onChange={(e) => setPick(e.target.value)}
          className="h-[42px] min-w-0 flex-1 rounded-[13px] border border-[#2a2a2f] bg-transparent px-3 text-[13px] text-fg-2 focus:border-lime focus:outline-none"
        >
          <option value="">+ Add step…</option>
          {models
            .filter((m) => !steps.includes(m.id))
            .map((m) => (
              <option key={m.id} value={m.id}>
                {m.id}
              </option>
            ))}
        </select>
        {pick && (
          <Button
            size="icon"
            className="h-[42px] w-[42px] rounded-[13px]"
            onClick={() => {
              setSteps((s) => addStep(s, pick));
              setPick("");
            }}
            aria-label="Confirm add step"
          >
            <Plus size={15} />
          </Button>
        )}
      </div>

      {save.isError && (
        <p role="alert" className="text-xs text-bad">
          {errorText(save.error)}
        </p>
      )}

      <div className="mt-auto flex flex-col gap-3 pt-2">
        <div className="h-px bg-line" />
        <dl className="flex flex-col gap-2 text-xs">
          <div className="flex items-center justify-between">
            <dt className="text-fg-3">Strategy</dt>
            <dd className="font-medium text-fg-2 capitalize">{active?.mode ?? "fallback"}</dd>
          </div>
          <div className="flex items-center justify-between">
            <dt className="text-fg-3">Stickiness</dt>
            <dd className="font-medium text-fg-2 num">{active?.stickiness ?? 1} requests</dd>
          </div>
        </dl>
        <div className="flex items-center justify-end gap-2 pt-1">
          <Button
            size="sm"
            className="h-[34px] px-3.5 text-[13px]"
            onClick={() => active && setSteps(comboStepModels(active))}
            disabled={save.isPending}
          >
            Cancel
          </Button>
          <Button
            size="sm"
            variant="primary"
            className="h-[34px] px-3.5 text-[13px]"
            onClick={() => save.mutate()}
            disabled={steps.length === 0 || save.isPending}
            busy={save.isPending}
          >
            <Check size={13} />
            {save.isPending ? "Saving…" : "Save combo"}
          </Button>
        </div>
      </div>
    </section>
  );
}

function MetricBox({ label, value, tone = "text-fg" }: { label: string; value: string; tone?: string }) {
  return (
    <div className="rounded-[12px] bg-panel-2 p-3">
      <p className="text-xs text-fg-3">{label}</p>
      <p className={`mt-1 truncate text-[17px] leading-none font-semibold num ${tone}`}>{value}</p>
    </div>
  );
}
