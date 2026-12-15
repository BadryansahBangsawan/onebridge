import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowDown, ArrowUp, Check, Copy, GripVertical, Play, Plus, Trash2, X } from "lucide-react";
import { type DragEvent, type FormEvent, useEffect, useState } from "react";
import { ApiError, api, type ComboMode, type Model } from "../../lib/api";
import { formatMs, kindLabel } from "../../lib/entities";
import { formatClock, formatPercent } from "../../lib/observe";
import { combosQuery, systemPromptsQuery, usageQuery } from "../../lib/queries";
import { useOnce } from "../../lib/useOnce";
import { useProviderProfiles } from "../../lib/useProviderProfile";
import { Button } from "../../ui/Button";
import { Field, TextInput } from "../../ui/Fields";
import { SlidePanel } from "../../ui/motion";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { Segmented } from "../../ui/Segmented";
import { errorText } from "../../ui/States";
import { TestPanel } from "../../ui/TestPanel";
import { useCopy } from "../shell/clipboard";
import { type ComboV3, DEFAULT_STEP_OVER, routingApi, STEP_OVER_OPTIONS, type StepOverClass } from "./api";
import {
  addStep,
  clampStickiness,
  comboNameError,
  comboStepModels,
  missingFromCatalog,
  moveStep,
  removeStep,
  reorderSteps,
  stepState,
} from "./combo";

export function ComboEditorForm({
  initial,
  models,
  supportsStepOver,
  existingNames = [],
  onDirtyChange,
  onSaved,
  onCancel,
  onDelete,
  formId = "combo-editor-form",
  showHeader = true,
  showFooter = true,
}: {
  initial: ComboV3 | null;
  models: Model[];
  supportsStepOver: boolean;
  existingNames?: string[];
  onDirtyChange?: (dirty: boolean) => void;
  onSaved: (savedName: string) => void;
  onCancel: () => void;
  onDelete?: (combo: ComboV3) => void;
  formId?: string;
  showHeader?: boolean;
  showFooter?: boolean;
}) {
  const qc = useQueryClient();
  const usage = useQuery(usageQuery(7));
  const prompts = useQuery(systemPromptsQuery(initial ? { target_kind: "combo", target: initial.name } : {}));
  const { state: copyState, copy } = useCopy();

  const [name, setName] = useState(initial?.name ?? "");
  const [mode, setMode] = useState<ComboMode>(initial?.mode ?? "fallback");
  const [stickiness, setStickiness] = useState(initial?.stickiness ?? 0);
  const [steps, setSteps] = useState<string[]>(initial ? comboStepModels(initial) : []);
  const [stepOver, setStepOver] = useState<StepOverClass[]>(
    initial?.step_over ? [...initial.step_over] : [...DEFAULT_STEP_OVER],
  );
  const [pick, setPick] = useState("");
  const [pickerOpen, setPickerOpen] = useState(initial === null);
  const [freshError, setFreshError] = useState<string | null>(null);
  const [savedNotice, setSavedNotice] = useState(false);
  const [force, setForce] = useState(false);
  const [touched, setTouched] = useState(false);
  const [dragIdx, setDragIdx] = useState<number | null>(null);
  const [overIdx, setOverIdx] = useState<number | null>(null);

  const known = new Set(models.map((m) => m.id));
  const modelsById = new Map(models.map((m) => [m.id, m]));
  const usageByModel = new Map((usage.data?.by_model ?? []).map((u) => [u.model, u]));
  const missing = missingFromCatalog(steps, known);
  const nameError = comboNameError(name, initial ? [] : existingNames) ?? freshError;
  const showStepOver = initial ? initial.step_over !== undefined : supportsStepOver;
  const initialSteps = initial ? comboStepModels(initial) : [];
  const initialStepOver = initial?.step_over ?? DEFAULT_STEP_OVER;
  const dirty =
    (!initial && name.trim() !== "") ||
    mode !== (initial?.mode ?? "fallback") ||
    stickiness !== (initial?.stickiness ?? 0) ||
    steps.length !== initialSteps.length ||
    steps.some((s, i) => s !== initialSteps[i]) ||
    (showStepOver &&
      (stepOver.length !== initialStepOver.length || stepOver.some((c) => !initialStepOver.includes(c)))) ||
    force;

  useEffect(() => {
    onDirtyChange?.(dirty);
  }, [dirty, onDirtyChange]);

  const save = useMutation({
    mutationFn: () =>
      routingApi.putCombo(name.trim(), {
        mode,
        stickiness: clampStickiness(stickiness),
        steps,
        ...(showStepOver ? { step_over: stepOver } : {}),
        ...(force ? { force: true } : {}),
      }),
    onSuccess: (saved) => {
      setSavedNotice(true);
      void qc.invalidateQueries({ queryKey: ["combos"] });
      onSaved(saved?.name || name.trim());
    },
  });
  function edited() {
    setSavedNotice(false);
    save.reset();
  }

  const send = useOnce(async () => {
    if (!initial) {
      try {
        const latest = ((await qc.fetchQuery({ ...combosQuery, staleTime: 0 })) ?? []) as ComboV3[];
        if (latest.some((c) => c.name === name.trim())) {
          setFreshError(comboNameError(name, [name.trim()]));
          return;
        }
      } catch (error) {
        setFreshError(`Couldn't check existing combos. ${errorText(error)}`);
        return;
      }
    }
    await save.mutateAsync();
  });

  const testCombo = useMutation({
    mutationFn: () => api.models.test(`combo:${initial?.name ?? name.trim()}`),
  });
  const profileFor = useProviderProfiles();

  const blocked = !!nameError || steps.length === 0 || (missing.length > 0 && !force);

  function submit(e: FormEvent) {
    e.preventDefault();
    setTouched(true);
    if (blocked) return;
    void send();
  }

  function toggleStepOver(cls: StepOverClass) {
    edited();
    setStepOver((cur) => (cur.includes(cls) ? cur.filter((x) => x !== cls) : [...cur, cls]));
  }

  function handleDragStart(e: DragEvent, index: number) {
    setDragIdx(index);
    e.dataTransfer.effectAllowed = "move";
    e.dataTransfer.setData("text/plain", String(index));
  }

  function handleDragOver(e: DragEvent, index: number) {
    e.preventDefault();
    if (overIdx !== index) setOverIdx(index);
  }

  function handleDrop(e: DragEvent, targetIndex: number) {
    e.preventDefault();
    const from = dragIdx ?? Number(e.dataTransfer.getData("text/plain"));
    if (Number.isInteger(from)) {
      edited();
      setSteps((cur) => reorderSteps(cur, from, targetIndex));
    }
    setDragIdx(null);
    setOverIdx(null);
  }

  const comboPrompt = (prompts.data ?? []).find(
    (p) => initial && p.target_kind === "combo" && p.target === initial.name && p.enabled,
  );
  const lastStepOver = initial?.stats?.last_step_over;
  const usedBy = initial?.used_by;

  return (
    <form id={formId} onSubmit={submit} noValidate className="flex h-full flex-col gap-4">
      {showHeader && (
        <div className="flex items-start justify-between gap-2.5 border-b border-line pb-3.5">
          <div className="min-w-0">
            <p className="text-[11px] font-medium text-fg-3">Combo editor</p>
            {initial ? (
              <div className="mt-0.5 flex items-center gap-1.5">
                <h2 className="truncate font-mono text-[15px] font-semibold text-fg num">
                  combo:{initial.name}
                </h2>
                <button
                  type="button"
                  onClick={() => void copy(`combo:${initial.name}`)}
                  aria-label={`Copy combo:${initial.name}`}
                  className="grid size-6 shrink-0 place-items-center rounded-md text-fg-3 hover:bg-panel-2 hover:text-fg"
                >
                  {copyState === "copied" ? <Check size={12} className="text-ok" /> : <Copy size={12} />}
                </button>
              </div>
            ) : (
              <h2 className="mt-0.5 text-[15px] font-semibold text-fg">New combo</h2>
            )}
          </div>
          {initial && onDelete && (
            <button
              type="button"
              onClick={() => onDelete(initial)}
              aria-label={`Delete ${initial.name}`}
              className="grid size-8 shrink-0 place-items-center rounded-lg border border-line-2 bg-panel-2 text-fg-3 transition-colors hover:border-bad/40 hover:bg-bad/10 hover:text-bad"
            >
              <Trash2 size={14} />
            </button>
          )}
        </div>
      )}

      {!initial && (
        <Field
          label="Name"
          error={!touched ? undefined : (nameError ?? undefined)}
          hint="Callers use it as combo:<name>."
        >
          {({ id, described, invalid }) => (
            <TextInput
              id={id}
              described={described}
              invalid={invalid}
              value={name}
              onChange={(e) => {
                setName(e.target.value);
                setFreshError(null);
                edited();
              }}
              onBlur={() => setTouched(true)}
              placeholder="coding-free"
              autoComplete="off"
              className="font-mono"
            />
          )}
        </Field>
      )}

      <div className="flex flex-col gap-1.5">
        <span className="text-xs font-medium text-fg-2">Routing strategy</span>
        <Segmented
          ariaLabel="Routing strategy"
          surface="inset"
          fullWidth
          value={mode}
          onChange={(next) => {
            edited();
            setMode(next);
          }}
          options={[
            { value: "fallback", label: "Fallback from #1" },
            { value: "round-robin", label: "Round-robin" },
          ]}
        />
      </div>

      {mode === "round-robin" && (
        <Field label="Stickiness" hint="Requests to stay on one step (0 = rotate every request).">
          {({ id, described }) => (
            <TextInput
              id={id}
              described={described}
              type="number"
              min={0}
              max={100}
              value={stickiness}
              onChange={(e) => {
                edited();
                setStickiness(Number(e.target.value));
              }}
              className="num"
            />
          )}
        </Field>
      )}

      {showStepOver && (
        <fieldset className="m-0 flex flex-col gap-2 border-0 p-0">
          <legend className="text-xs font-medium text-fg-2">Step over to next model on</legend>
          <div className="flex flex-wrap gap-1.5">
            {STEP_OVER_OPTIONS.map((opt) => {
              const active = stepOver.includes(opt.id);
              return (
                <button
                  key={opt.id}
                  type="button"
                  aria-pressed={active}
                  onClick={() => toggleStepOver(opt.id)}
                  className={`inline-flex h-8 items-center gap-1.5 rounded-lg border px-2.5 text-xs font-medium transition-colors ${
                    active
                      ? "border-lime/35 bg-olive-tint text-fg"
                      : "border-line-2 bg-panel-2 text-fg-3 hover:border-line-3 hover:text-fg-2"
                  }`}
                >
                  <Check size={12} className={active ? "text-lime" : "opacity-30"} />
                  {opt.label}
                </button>
              );
            })}
          </div>
        </fieldset>
      )}

      <div className="flex flex-col gap-2">
        <div className="flex items-center justify-between gap-2">
          <span className="text-xs font-medium text-fg-2">Cascade order</span>
          <span className="text-[11px] text-fg-3">Drag to reorder</span>
        </div>

        {steps.length === 0 ? (
          <p className="rounded-xl border border-dashed border-line-2 px-3 py-4 text-center text-xs text-fg-3">
            Add at least one model step below.
          </p>
        ) : (
          <ol className="flex flex-col gap-1.5">
            {steps.map((s, i) => {
              const state = stepState(
                { model: s, gone: initial?.steps.find((x) => x.model === s)?.gone ?? false },
                known,
              );
              const prov = s.split("/")[0] ?? "gemini";
              const modelInfo = modelsById.get(s);
              const u = usageByModel.get(s);
              const dotColor =
                state !== "ok"
                  ? "bg-bad"
                  : modelInfo?.status === "limited"
                    ? "bg-warn"
                    : modelInfo?.status === "down"
                      ? "bg-bad"
                      : "bg-ok";
              const metaLine =
                state === "gone"
                  ? "Left the catalog (GONE)"
                  : state === "unknown"
                    ? "Not in catalog"
                    : [
                        u?.ttft_p50_ms != null ? formatMs(u.ttft_p50_ms) : null,
                        u
                          ? formatPercent(u.success_rate)
                          : modelInfo?.status === "limited"
                            ? "Rate-limited"
                            : "Ready",
                      ]
                        .filter(Boolean)
                        .join(" · ");

              return (
                <li
                  key={s}
                  draggable
                  onDragStart={(e) => handleDragStart(e, i)}
                  onDragOver={(e) => handleDragOver(e, i)}
                  onDrop={(e) => handleDrop(e, i)}
                  onDragEnd={() => {
                    setDragIdx(null);
                    setOverIdx(null);
                  }}
                  className={`flex items-center gap-2 rounded-xl border px-2.5 py-2 transition-colors ${
                    overIdx === i && dragIdx !== i
                      ? "border-lime bg-olive-tint/60"
                      : state === "ok"
                        ? "border-line-2 bg-panel-2"
                        : "border-bad/40 bg-bad/8"
                  }`}
                >
                  <GripVertical size={13} className="shrink-0 cursor-grab text-fg-4" aria-hidden />
                  <span className="w-3.5 shrink-0 text-[11px] font-semibold text-fg-3 num">{i + 1}</span>
                  <ProviderLogo kind={prov} name={kindLabel(prov)} profile={profileFor(prov)} size={22} />
                  <div className="min-w-0 flex-1">
                    <p
                      className={`truncate font-mono text-xs font-medium num ${
                        state === "ok" ? "text-fg" : "text-bad line-through"
                      }`}
                    >
                      {s}
                    </p>
                    <p className="mt-0.5 flex items-center gap-1.5 text-[11px] text-fg-3 num">
                      <span className={`size-1.5 shrink-0 rounded-full ${dotColor}`} />
                      <span className={`truncate ${state !== "ok" ? "text-bad" : ""}`}>{metaLine}</span>
                    </p>
                  </div>
                  <div className="flex shrink-0 items-center gap-0.5">
                    <button
                      type="button"
                      aria-label={`Move ${s} up`}
                      disabled={i === 0}
                      onClick={() => {
                        edited();
                        setSteps((v) => moveStep(v, i, -1));
                      }}
                      className="grid size-6 place-items-center rounded-md text-fg-3 hover:bg-raise hover:text-fg disabled:opacity-25"
                    >
                      <ArrowUp size={12} />
                    </button>
                    <button
                      type="button"
                      aria-label={`Move ${s} down`}
                      disabled={i === steps.length - 1}
                      onClick={() => {
                        edited();
                        setSteps((v) => moveStep(v, i, 1));
                      }}
                      className="grid size-6 place-items-center rounded-md text-fg-3 hover:bg-raise hover:text-fg disabled:opacity-25"
                    >
                      <ArrowDown size={12} />
                    </button>
                    <button
                      type="button"
                      aria-label={`Remove ${s}`}
                      onClick={() => {
                        edited();
                        setSteps((v) => removeStep(v, i));
                      }}
                      className="grid size-6 place-items-center rounded-md text-fg-3 hover:bg-bad/15 hover:text-bad"
                    >
                      <X size={13} />
                    </button>
                  </div>
                </li>
              );
            })}
          </ol>
        )}

        {!pickerOpen ? (
          <button
            type="button"
            onClick={() => setPickerOpen(true)}
            className="flex h-9 w-full items-center justify-center gap-1.5 rounded-xl border border-dashed border-line-3 bg-panel-2/40 text-xs font-medium text-fg-2 transition-colors hover:border-lime/50 hover:text-fg"
          >
            <Plus size={13} />
            Add fallback model step
          </button>
        ) : (
          <div className="flex gap-2">
            <label className="min-w-0 flex-1">
              <span className="sr-only">Add a model from the catalog</span>
              <select
                value={pick}
                onChange={(e) => setPick(e.target.value)}
                className="h-9 w-full rounded-xl border border-line-2 bg-panel-2 px-3 text-xs text-fg focus:border-lime/50 focus:outline-none"
              >
                <option value="">Add a model…</option>
                {models
                  .filter((m) => !steps.includes(m.id))
                  .map((m) => (
                    <option key={m.id} value={m.id}>
                      {m.id}
                    </option>
                  ))}
              </select>
            </label>
            <Button
              size="sm"
              className="h-9"
              onClick={() => {
                edited();
                setSteps((v) => addStep(v, pick));
                setPick("");
              }}
              disabled={!pick}
            >
              <Plus size={13} />
              Add step
            </Button>
          </div>
        )}
      </div>

      {missing.length > 0 && (
        <div className="rounded-xl border border-bad/30 bg-bad/5 px-3 py-2.5 text-xs">
          <p className="text-bad">
            Not in the catalog: <span className="font-mono num">{missing.join(", ")}</span>. A request that
            reaches this step fails.
          </p>
          <label className="mt-2 flex items-center gap-2 text-fg-2">
            <input
              type="checkbox"
              checked={force}
              onChange={(e) => {
                edited();
                setForce(e.target.checked);
              }}
              className="size-4 accent-[var(--color-lime)]"
            />
            Save anyway with these steps
          </label>
        </div>
      )}

      {initial && (
        <dl className="flex flex-col gap-2 rounded-xl border border-line bg-panel-2 px-3.5 py-3 text-xs">
          {usedBy !== undefined && (
            <div className="flex items-center justify-between gap-2">
              <dt className="text-fg-3">Used by clients</dt>
              <dd className="truncate font-mono text-fg num">
                {usedBy.length > 0 ? usedBy.join(", ") : "None in 24h"}
              </dd>
            </div>
          )}
          {lastStepOver !== undefined && (
            <div className="flex items-center justify-between gap-2">
              <dt className="text-fg-3">Last step-over</dt>
              <dd className="truncate font-mono text-warn num">
                {lastStepOver
                  ? `${formatClock(lastStepOver.ts_ms)} · ${lastStepOver.from} → ${lastStepOver.to} (${lastStepOver.code})`
                  : "None in 24h"}
              </dd>
            </div>
          )}
          <div className="flex items-center justify-between gap-2">
            <dt className="text-fg-3">System prompt</dt>
            <dd className="truncate text-fg-2">
              {comboPrompt ? `${comboPrompt.mode} (v${comboPrompt.version})` : "Inherits target model"}
            </dd>
          </div>
        </dl>
      )}

      {testCombo.isError && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-xs text-bad">
          {errorText(testCombo.error)}
        </p>
      )}
      {testCombo.data && <TestPanel result={testCombo.data} />}

      {savedNotice && !save.isPending && (
        <p role="status" className="rounded-xl bg-ok/10 px-3 py-2 text-xs text-ok">
          Combo saved.
        </p>
      )}

      {save.isError && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-xs text-bad">
          {save.error instanceof ApiError && save.error.code === "unknown_model"
            ? `${errorText(save.error)} Tick “Save anyway” to keep the missing steps.`
            : `Couldn't save the combo. ${errorText(save.error)}`}
        </p>
      )}

      {showFooter && (
        <div className="mt-auto flex items-center gap-2 border-t border-line pt-3.5">
          {initial && onDelete && !showHeader && (
            <Button
              size="sm"
              variant="ghost"
              className="h-9 px-2.5 text-fg-3 hover:bg-bad/10 hover:text-bad"
              onClick={() => onDelete(initial)}
              aria-label={`Delete ${initial.name}`}
              title="Delete combo"
            >
              <Trash2 size={14} />
            </Button>
          )}
          {initial && (
            <Button
              size="sm"
              className="h-9 px-3"
              onClick={() => testCombo.mutate()}
              disabled={testCombo.isPending}
              busy={testCombo.isPending}
            >
              <Play size={12} />
              {testCombo.isPending ? "Testing…" : "Test"}
            </Button>
          )}
          <Button
            size="sm"
            variant="secondary"
            className="h-9 px-3"
            onClick={onCancel}
            disabled={save.isPending}
          >
            Cancel
          </Button>
          <Button
            size="sm"
            variant="primary"
            type="submit"
            disabled={(touched && blocked) || steps.length === 0 || save.isPending}
            busy={save.isPending}
            className="h-9 flex-1 justify-center"
          >
            <Check size={13} />
            {save.isPending ? "Saving…" : "Save combo"}
          </Button>
        </div>
      )}
    </form>
  );
}

/** Right-side inline desktop card wrapper with SlidePanel motion. */
export function InlineComboEditor(props: {
  initial: ComboV3 | null;
  models: Model[];
  supportsStepOver: boolean;
  existingNames?: string[];
  onDirtyChange?: (dirty: boolean) => void;
  onSaved: (savedName: string) => void;
  onCancel: () => void;
  onDelete?: (combo: ComboV3) => void;
}) {
  return (
    <SlidePanel className="h-full">
      <aside aria-label="Combo editor" className="panel flex h-full min-w-0 flex-col p-[18px] sm:p-5">
        <ComboEditorForm {...props} />
      </aside>
    </SlidePanel>
  );
}
