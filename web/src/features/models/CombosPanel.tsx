import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowDown, ArrowUp, ListOrdered, Plus, Trash2, X } from "lucide-react";
import { type FormEvent, useEffect, useState } from "react";
import { ApiError, api, type Combo, type ComboMode, type Model } from "../../lib/api";
import { formatAgo } from "../../lib/format";
import { combosQuery, modelsQuery } from "../../lib/queries";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { Dialog } from "../../ui/Dialog";
import { Field, Select, TextInput } from "../../ui/Fields";
import { Empty, ErrorState, errorText, Skeleton } from "../../ui/States";
import {
  addStep,
  clampStickiness,
  comboNameError,
  comboStepModels,
  comboSummary,
  missingFromCatalog,
  moveStep,
  removeStep,
  stepState,
} from "./combo";

export function CombosPanel({ openNewSignal = 0 }: { openNewSignal?: number } = {}) {
  const combos = useQuery(combosQuery);
  const models = useQuery(modelsQuery);
  const qc = useQueryClient();
  const [editor, setEditor] = useState<Combo | "new" | null>(null);
  const [deleting, setDeleting] = useState<Combo | null>(null);

  useEffect(() => {
    if (openNewSignal > 0) setEditor("new");
  }, [openNewSignal]);

  const known = new Set((models.data ?? []).map((m) => m.id));

  const remove = useMutation({
    mutationFn: (name: string) => api.combos.remove(name),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["combos"] }),
  });

  return (
    <>
      <div className="mb-4 flex items-center justify-between gap-3">
        <p className="text-[13px] text-fg-2">
          A combo turns one model id into an ordered chain of models with failover.
        </p>
        <Button variant="primary" size="sm" onClick={() => setEditor("new")}>
          <Plus size={14} />
          New combo
        </Button>
      </div>

      {combos.isPending && (
        <div className="flex flex-col gap-2" role="status" aria-label="Loading combos">
          {[0, 1, 2].map((i) => (
            <Skeleton key={i} className="h-20" />
          ))}
        </div>
      )}

      {combos.isError && (
        <section className="panel">
          <ErrorState error={combos.error} onRetry={() => combos.refetch()} retrying={combos.isFetching} />
        </section>
      )}

      {combos.data && combos.data.length === 0 && (
        <section className="panel">
          <Empty
            icon={<ListOrdered size={20} />}
            title="No combos yet"
            action={
              <Button variant="primary" size="sm" onClick={() => setEditor("new")}>
                New combo
              </Button>
            }
          >
            Name a chain once, then call it as <span className="num">combo:name</span>.
          </Empty>
        </section>
      )}

      {combos.data && combos.data.length > 0 && (
        <section className="panel overflow-hidden" aria-label="Combos">
          <ul>
            {combos.data.map((c) => (
              <li key={c.name} className="border-b border-line/70 px-5 py-4 last:border-b-0">
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="min-w-0">
                    <p className="flex flex-wrap items-baseline gap-2">
                      <span className="text-sm font-semibold num">combo:{c.name}</span>
                      <span className="text-xs text-fg-3">{comboSummary(c)}</span>
                    </p>
                    <div className="mt-2 flex flex-wrap items-center gap-1.5">
                      {c.steps.map((s, i) => {
                        const state = stepState(s, known);
                        return (
                          <span
                            key={s.model}
                            className={`inline-flex items-center gap-1 rounded-[7px] px-2 py-0.5 text-[11px] ${
                              state === "ok"
                                ? "bg-raise text-fg-2"
                                : "bg-bad/15 font-semibold text-bad line-through"
                            }`}
                            title={
                              state === "gone"
                                ? "This model left the catalog"
                                : state === "unknown"
                                  ? "This model is not in the catalog on this host"
                                  : s.model
                            }
                          >
                            <span className="text-fg-3 num">{i + 1}</span>
                            <span className="num">{s.model}</span>
                            {state !== "ok" && <span className="no-underline">({state})</span>}
                          </span>
                        );
                      })}
                    </div>
                  </div>
                  <div className="flex items-center gap-2">
                    <span className="hidden text-xs text-fg-3 sm:inline">{formatAgo(c.updated_at_ms)}</span>
                    <Button size="sm" onClick={() => setEditor(c)}>
                      Edit
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      aria-label={`Delete ${c.name}`}
                      onClick={() => setDeleting(c)}
                    >
                      <Trash2 size={14} />
                    </Button>
                  </div>
                </div>
              </li>
            ))}
          </ul>
        </section>
      )}

      <ComboDialog
        key={editor === "new" ? "new" : (editor?.name ?? "closed")}
        open={editor !== null}
        initial={editor === "new" ? null : editor}
        models={models.data ?? []}
        onClose={() => setEditor(null)}
      />

      <ConfirmDialog
        open={deleting !== null}
        onClose={() => setDeleting(null)}
        title="Delete combo?"
        body={
          <>
            <span className="font-semibold num">combo:{deleting?.name}</span> stops resolving for callers.
            This cannot be undone.
          </>
        }
        confirmLabel="Delete combo"
        onConfirm={() => remove.mutateAsync(deleting?.name ?? "")}
      />
    </>
  );
}

function ComboDialog({
  open,
  initial,
  models,
  onClose,
}: {
  open: boolean;
  initial: Combo | null;
  models: Model[];
  onClose: () => void;
}) {
  const qc = useQueryClient();
  const [name, setName] = useState(initial?.name ?? "");
  const [mode, setMode] = useState<ComboMode>(initial?.mode ?? "fallback");
  const [stickiness, setStickiness] = useState(initial?.stickiness ?? 0);
  const [steps, setSteps] = useState<string[]>(initial ? comboStepModels(initial) : []);
  const [pick, setPick] = useState("");
  const [force, setForce] = useState(false);
  const [touched, setTouched] = useState(false);
  const known = new Set(models.map((m) => m.id));
  const missing = missingFromCatalog(steps, known);
  const nameError = comboNameError(name);

  const save = useMutation({
    mutationFn: () =>
      api.combos.put(name.trim(), {
        mode,
        stickiness: clampStickiness(stickiness),
        steps,
        ...(force ? { force: true } : {}),
      }),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["combos"] });
      onClose();
    },
  });
  const send = useOnce(() => save.mutateAsync());

  const blocked = !!nameError || steps.length === 0 || (missing.length > 0 && !force);

  function submit(e: FormEvent) {
    e.preventDefault();
    setTouched(true);
    if (blocked) return;
    void send();
  }

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={initial ? `Edit combo:${initial.name}` : "New combo"}
      width={640}
      footer={
        <>
          <Button variant="ghost" onClick={onClose} disabled={save.isPending}>
            Cancel
          </Button>
          <Button
            variant="primary"
            type="submit"
            form="combo-editor-form"
            disabled={(touched && blocked) || steps.length === 0 || save.isPending}
            busy={save.isPending}
          >
            {save.isPending ? "Saving…" : "Save combo"}
          </Button>
        </>
      }
    >
      <form id="combo-editor-form" onSubmit={submit} noValidate className="flex flex-col gap-4">
        <Field
          label="Name"
          error={initial || !touched ? undefined : (nameError ?? undefined)}
          hint={
            initial
              ? "A combo's name can't change; delete it and create a new one."
              : "Callers use it as combo:<name>."
          }
        >
          {({ id, described, invalid }) => (
            <TextInput
              id={id}
              described={described}
              invalid={invalid}
              value={name}
              onChange={(e) => setName(e.target.value)}
              onBlur={() => setTouched(true)}
              disabled={!!initial}
              placeholder="fast-coding"
              autoComplete="off"
              autoFocus={!initial}
            />
          )}
        </Field>

        <div className="grid gap-4 sm:grid-cols-[1fr_140px]">
          <Field
            label="Mode"
            hint={
              mode === "fallback"
                ? "Try each step in order until one answers."
                : "Spread requests across the steps in turn."
            }
          >
            {({ id }) => (
              <Select id={id} value={mode} onChange={(e) => setMode(e.target.value as ComboMode)}>
                <option value="fallback">Fallback chain</option>
                <option value="round-robin">Round-robin</option>
              </Select>
            )}
          </Field>
          <Field label="Stickiness" hint="Requests to stay on one step (0 = every request).">
            {({ id, described }) => (
              <TextInput
                id={id}
                described={described}
                type="number"
                min={0}
                max={100}
                value={stickiness}
                onChange={(e) => setStickiness(Number(e.target.value))}
              />
            )}
          </Field>
        </div>

        <div className="flex flex-col gap-2">
          <p className="text-[13px] font-medium">Steps</p>
          {steps.length === 0 ? (
            <p className="rounded-xl border border-dashed border-line-2 px-3 py-4 text-center text-[13px] text-fg-3">
              Add at least one model.
            </p>
          ) : (
            <ol className="flex flex-col gap-1.5">
              {steps.map((s, i) => {
                const state = stepState(
                  { model: s, gone: initial?.steps.find((x) => x.model === s)?.gone ?? false },
                  known,
                );
                return (
                  <li
                    key={s}
                    className={`flex items-center gap-2 rounded-xl border px-3 py-2 ${
                      state === "ok" ? "border-line-2 bg-panel-2" : "border-bad/40 bg-bad/5"
                    }`}
                  >
                    <span className="w-4 shrink-0 text-xs text-fg-3 num">{i + 1}</span>
                    <span
                      className={`min-w-0 flex-1 truncate text-[13px] num ${state === "ok" ? "" : "text-bad"}`}
                    >
                      {s}
                      {state !== "ok" && (
                        <span className="ml-2 text-[11px] font-semibold">
                          {state === "gone" ? "left the catalog" : "not in catalog"}
                        </span>
                      )}
                    </span>
                    <button
                      type="button"
                      aria-label={`Move ${s} up`}
                      disabled={i === 0}
                      onClick={() => setSteps((v) => moveStep(v, i, -1))}
                      className="grid size-7 place-items-center rounded-lg text-fg-3 hover:bg-raise hover:text-fg disabled:opacity-30"
                    >
                      <ArrowUp size={14} />
                    </button>
                    <button
                      type="button"
                      aria-label={`Move ${s} down`}
                      disabled={i === steps.length - 1}
                      onClick={() => setSteps((v) => moveStep(v, i, 1))}
                      className="grid size-7 place-items-center rounded-lg text-fg-3 hover:bg-raise hover:text-fg disabled:opacity-30"
                    >
                      <ArrowDown size={14} />
                    </button>
                    <button
                      type="button"
                      aria-label={`Remove ${s}`}
                      onClick={() => setSteps((v) => removeStep(v, i))}
                      className="grid size-7 place-items-center rounded-lg text-fg-3 hover:bg-bad/15 hover:text-bad"
                    >
                      <X size={14} />
                    </button>
                  </li>
                );
              })}
            </ol>
          )}

          <div className="flex flex-col gap-2 sm:flex-row">
            <label className="min-w-0 flex-1">
              <span className="sr-only">Add a model from the catalog</span>
              <select
                value={pick}
                onChange={(e) => setPick(e.target.value)}
                className="h-10 w-full rounded-xl border border-line-2 bg-panel-2 px-3 text-sm focus:border-lime/50 focus:outline-none"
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
              size="md"
              onClick={() => {
                setSteps((v) => addStep(v, pick));
                setPick("");
              }}
              disabled={!pick}
            >
              <Plus size={14} />
              Add step
            </Button>
          </div>
        </div>

        {missing.length > 0 && (
          <div className="rounded-xl border border-bad/30 bg-bad/5 px-3 py-2.5 text-[13px]">
            <p className="text-bad">
              Not in the catalog: <span className="num">{missing.join(", ")}</span>. A request that reaches
              this step fails.
            </p>
            <label className="mt-2 flex items-center gap-2 text-fg-2">
              <input
                type="checkbox"
                checked={force}
                onChange={(e) => setForce(e.target.checked)}
                className="size-4 accent-[var(--color-lime)]"
              />
              Save anyway with these steps
            </label>
          </div>
        )}

        {save.isError && (
          <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
            {save.error instanceof ApiError && save.error.code === "unknown_model"
              ? `${errorText(save.error)} Tick “Save anyway” to keep the missing steps.`
              : `Couldn't save the combo. ${errorText(save.error)}`}
          </p>
        )}
      </form>
    </Dialog>
  );
}
