import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowDown, ArrowUp, Check, GitBranch, Play, Plus, X } from "lucide-react";
import { useEffect, useState } from "react";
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
import { ModelPrompt } from "./ModelPrompt";

export type InspectorMode = "test" | "prompt" | "bench";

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
  onClose,
}: {
  model: Model | null;
  usage?: UsageModel;
  models: Model[];
  mode: InspectorMode;
  onMode: (next: InspectorMode) => void;
  testResult: TestResult | null;
  testError: unknown;
  testing: boolean;
  onRunTest: (modelId: string) => void;
  onClose?: () => void;
}) {
  const bench = useQuery({ ...benchQuery(model?.id), enabled: model !== null });
  const latestBench = bench.data?.[0];

  return (
    <div className="flex flex-col gap-4">
      {model ? (
        <section className="panel flex flex-col gap-4 p-5" aria-label={`Inspect ${model.id}`}>
          <div className="flex items-start justify-between gap-2.5">
            <div className="flex min-w-0 items-center gap-2.5">
              <ProviderLogo kind={model.provider} name={kindLabel(model.provider)} size={32} />
              <div className="min-w-0">
                <h2 className="truncate text-[15px] font-semibold leading-tight text-fg">
                  {model.display || model.upstream_id}
                </h2>
                <p className="mt-0.5 truncate text-[11.5px] text-fg-3 num" title={model.id}>
                  {model.id}
                </p>
              </div>
            </div>
            {onClose && (
              <button
                type="button"
                onClick={onClose}
                aria-label="Close inspector"
                className="grid size-7 shrink-0 place-items-center rounded-lg text-fg-3 hover:bg-panel-2 hover:text-fg"
              >
                <X size={15} />
              </button>
            )}
          </div>

          <div className="grid grid-cols-3 gap-2">
            <MetricBox
              label="Bench"
              value={latestBench ? String(Math.round(latestBench.score_total)) : "—"}
              tone={latestBench ? "text-lime" : "text-fg-2"}
            />
            <MetricBox label="TTFT" value={usage?.ttft_p50_ms != null ? formatMs(usage.ttft_p50_ms) : "—"} />
            <MetricBox label="Success" value={usage ? formatPercent(usage.success_rate) : "—"} />
          </div>

          <Segmented
            size="sm"
            ariaLabel="Model panel mode"
            value={mode}
            onChange={onMode}
            options={[
              { value: "test", label: "Test" },
              { value: "prompt", label: "System prompt" },
              { value: "bench", label: "Bench" },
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
                        <p className="text-[11px] text-fg-3">{formatMs(run.ttft_ms)}</p>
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
        </section>
      ) : null}

      {mode !== "prompt" && <QuickComboCard models={models} />}
    </div>
  );
}

function QuickComboCard({ models }: { models: Model[] }) {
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

  if (list.length === 0) return null;

  return (
    <section className="panel flex flex-col gap-3 p-5" aria-label="Combo editor">
      <div>
        <h3 className="text-[15px] font-semibold">Combo</h3>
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
          className="h-9 w-full rounded-xl border border-line-2 bg-panel-2 pr-3 pl-9 text-xs font-medium text-fg focus:border-lime/50 focus:outline-none num"
        >
          {list.map((c) => (
            <option key={c.name} value={c.name}>
              combo:{c.name}
            </option>
          ))}
        </select>
      </label>

      <ol className="flex flex-col gap-1.5">
        {steps.map((stepId, i) => {
          const prov = stepId.split("/")[0] ?? "gemini";
          return (
            <li
              key={stepId}
              className="flex items-center gap-2 rounded-xl border border-line bg-panel-2 px-2.5 py-2 text-xs"
            >
              <span className="w-4 shrink-0 text-fg-3 num">{i + 1}</span>
              <ProviderLogo kind={prov} name={kindLabel(prov)} size={20} />
              <span className="min-w-0 flex-1 truncate text-fg-2 num">{stepId}</span>
              <button
                type="button"
                aria-label={`Move ${stepId} up`}
                disabled={i === 0}
                onClick={() => setSteps((s) => moveStep(s, i, -1))}
                className="grid size-6 place-items-center rounded-md text-fg-3 hover:bg-raise hover:text-fg disabled:opacity-30"
              >
                <ArrowUp size={12} />
              </button>
              <button
                type="button"
                aria-label={`Move ${stepId} down`}
                disabled={i === steps.length - 1}
                onClick={() => setSteps((s) => moveStep(s, i, 1))}
                className="grid size-6 place-items-center rounded-md text-fg-3 hover:bg-raise hover:text-fg disabled:opacity-30"
              >
                <ArrowDown size={12} />
              </button>
              <button
                type="button"
                aria-label={`Remove ${stepId}`}
                onClick={() => setSteps((s) => removeStep(s, i))}
                className="grid size-6 place-items-center rounded-md text-fg-3 hover:bg-bad/15 hover:text-bad"
              >
                <X size={12} />
              </button>
            </li>
          );
        })}
      </ol>

      <div className="flex gap-1.5">
        <select
          aria-label="Add model to combo"
          value={pick}
          onChange={(e) => setPick(e.target.value)}
          className="h-8 min-w-0 flex-1 rounded-xl border border-dashed border-line-2 bg-panel px-2.5 text-xs text-fg-2 focus:border-lime/50 focus:outline-none"
        >
          <option value="">Add step…</option>
          {models
            .filter((m) => !steps.includes(m.id))
            .map((m) => (
              <option key={m.id} value={m.id}>
                {m.id}
              </option>
            ))}
        </select>
        <Button
          size="sm"
          onClick={() => {
            if (!pick) return;
            setSteps((s) => addStep(s, pick));
            setPick("");
          }}
          disabled={!pick}
        >
          <Plus size={12} />
        </Button>
      </div>

      {save.isError && (
        <p role="alert" className="text-xs text-bad">
          {errorText(save.error)}
        </p>
      )}

      <div className="flex gap-2 pt-1">
        <Button
          size="sm"
          className="flex-1"
          onClick={() => active && setSteps(comboStepModels(active))}
          disabled={save.isPending}
        >
          Reset
        </Button>
        <Button
          size="sm"
          variant="primary"
          className="flex-1"
          onClick={() => save.mutate()}
          disabled={steps.length === 0 || save.isPending}
          busy={save.isPending}
        >
          <Check size={13} />
          {save.isPending ? "Saving…" : "Save combo"}
        </Button>
      </div>
    </section>
  );
}

function MetricBox({ label, value, tone = "text-fg" }: { label: string; value: string; tone?: string }) {
  return (
    <div className="rounded-xl border border-line/70 bg-panel-2 px-2.5 py-2">
      <p className="text-[10.5px] text-fg-3">{label}</p>
      <p className={`mt-0.5 truncate text-sm font-semibold num ${tone}`}>{value}</p>
    </div>
  );
}
