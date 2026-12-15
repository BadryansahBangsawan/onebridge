import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowRight, GitBranch, ListOrdered, Play, Plus, Repeat, Trash2 } from "lucide-react";
import { Fragment, useEffect, useState } from "react";
import { api } from "../../lib/api";
import { kindLabel } from "../../lib/entities";
import { exact, formatPercent, successTone } from "../../lib/observe";
import { combosQuery, modelsQuery } from "../../lib/queries";
import { useProviderProfiles } from "../../lib/useProviderProfile";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { Dialog } from "../../ui/Dialog";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { Empty, ErrorState, errorText, Skeleton } from "../../ui/States";
import { TestPanel } from "../../ui/TestPanel";
import type { ComboV3 } from "./api";
import { ComboEditorForm } from "./ComboEditor";
import { stepState } from "./combo";

export function CombosPanel({
  embedded = false,
  selectedName,
  onSelect,
  onRequestNew,
  onRequestDelete,
  openNewSignal = 0,
}: {
  embedded?: boolean;
  selectedName?: string | null;
  onSelect?: (combo: ComboV3) => void;
  onRequestNew?: () => void;
  onRequestDelete?: (combo: ComboV3) => void;
  openNewSignal?: number;
} = {}) {
  const combos = useQuery(combosQuery);
  const models = useQuery(modelsQuery);
  const qc = useQueryClient();
  const [modalEditor, setModalEditor] = useState<ComboV3 | "new" | null>(null);
  const [deleting, setDeleting] = useState<ComboV3 | null>(null);
  const [testingName, setTestingName] = useState<string | null>(null);

  useEffect(() => {
    if (openNewSignal > 0) {
      if (onRequestNew) onRequestNew();
      else setModalEditor("new");
    }
  }, [openNewSignal, onRequestNew]);

  const list = (combos.data ?? []) as ComboV3[];
  const known = new Set((models.data ?? []).map((m) => m.id));
  const modelsById = new Map((models.data ?? []).map((m) => [m.id, m]));
  const supportsStepOver = list.some((c) => c.step_over !== undefined);

  const remove = useMutation({
    mutationFn: (name: string) => api.combos.remove(name),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["combos"] }),
  });

  const quickTest = useMutation({
    mutationFn: (comboName: string) => api.models.test(`combo:${comboName}`),
    onMutate: (comboName) => setTestingName(comboName),
  });

  function handleSelect(c: ComboV3) {
    if (onSelect) onSelect(c);
    else setModalEditor(c);
  }

  function handleNew() {
    if (onRequestNew) onRequestNew();
    else setModalEditor("new");
  }

  function handleDelete(c: ComboV3) {
    if (onRequestDelete) onRequestDelete(c);
    else setDeleting(c);
  }
  const profileFor = useProviderProfiles();

  const body = (
    <>
      {!embedded && (
        <div className="mb-4 flex items-center justify-between gap-3">
          <p className="text-[13px] text-fg-2">
            A combo turns one model id into an ordered chain of models with failover.
          </p>
          <Button variant="primary" size="sm" onClick={handleNew}>
            <Plus size={14} />
            New combo
          </Button>
        </div>
      )}

      {combos.isPending && (
        <div className="flex flex-col gap-3" role="status" aria-label="Loading combos">
          {[0, 1, 2].map((i) => (
            <Skeleton key={i} className="h-[116px]" />
          ))}
        </div>
      )}

      {combos.isError && (
        <ErrorState error={combos.error} onRetry={() => combos.refetch()} retrying={combos.isFetching} />
      )}

      {combos.data && list.length === 0 && (
        <Empty
          icon={<ListOrdered size={20} />}
          title="No combos yet"
          action={
            <Button variant="primary" size="sm" onClick={handleNew}>
              New combo
            </Button>
          }
        >
          Name a chain once, then call it as <span className="font-mono num">combo:name</span>.
        </Empty>
      )}

      {list.length > 0 && (
        <ul className="flex flex-col gap-3" aria-label="Combos">
          {list.map((c) => {
            const isEditing = selectedName === c.name;
            const goneCount = c.steps.filter((s) => stepState(s, known) !== "ok").length;
            const stats = c.stats;
            const usedBy = c.used_by;
            const isTestingThis = testingName === c.name;

            return (
              <li
                key={c.name}
                className={`rounded-2xl border p-3.5 transition-colors ${
                  isEditing
                    ? "border-lime/55 bg-olive-tint/60"
                    : "border-line bg-panel-2/70 hover:border-line-2"
                }`}
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <button
                    type="button"
                    onClick={() => handleSelect(c)}
                    className="flex min-w-0 flex-wrap items-center gap-2 text-left"
                  >
                    <span
                      className={`grid size-6 shrink-0 place-items-center rounded-md ${
                        isEditing ? "bg-lime/15 text-lime" : "bg-panel text-fg-3"
                      }`}
                    >
                      {c.mode === "round-robin" ? <Repeat size={13} /> : <GitBranch size={13} />}
                    </span>
                    <span className="truncate font-mono text-[14px] font-semibold text-fg num">
                      combo:{c.name}
                    </span>
                    <span className="rounded-md border border-line-2 bg-panel px-2 py-0.5 text-[11px] font-medium text-fg-2">
                      {c.mode === "round-robin" ? "Round-robin" : "Fallback"}
                    </span>
                    {goneCount > 0 && (
                      <span className="rounded-md border border-bad/35 bg-bad/15 px-2 py-0.5 text-[11px] font-semibold text-bad num">
                        {goneCount} gone {goneCount === 1 ? "step" : "steps"}
                      </span>
                    )}
                  </button>

                  <div className="flex items-center gap-2">
                    {stats && (
                      <span className="hidden text-xs text-fg-3 sm:inline num">
                        {exact(stats.requests_24h)} req
                        {stats.success_rate != null ? ` · ${formatPercent(stats.success_rate)}` : ""}
                        {usedBy && usedBy.length > 0 ? ` · ${usedBy.join(", ")}` : ""}
                      </span>
                    )}
                    {stats?.success_rate != null && (
                      <span
                        className={`text-xs font-semibold sm:hidden num ${successTone(stats.success_rate)}`}
                      >
                        {formatPercent(stats.success_rate)}
                      </span>
                    )}
                    {isEditing && (
                      <span className="hidden rounded-md border border-lime/35 bg-olive-tint px-2 py-0.5 text-[11px] font-semibold text-lime sm:inline">
                        Editing
                      </span>
                    )}
                    {!embedded && (
                      <>
                        <Button size="sm" onClick={() => handleSelect(c)}>
                          Edit
                        </Button>
                        <Button
                          size="sm"
                          variant="ghost"
                          aria-label={`Delete ${c.name}`}
                          onClick={() => handleDelete(c)}
                        >
                          <Trash2 size={14} />
                        </Button>
                      </>
                    )}
                  </div>
                </div>

                {stats && (
                  <p className="mt-1 text-[11.5px] text-fg-3 sm:hidden num">
                    {c.mode === "round-robin" ? "Round-robin" : "Fallback from #1"} ·{" "}
                    {exact(stats.requests_24h)} req
                    {usedBy && usedBy.length > 0 ? ` · ${usedBy.join(", ")}` : ""}
                  </p>
                )}

                <div className="mt-3 flex flex-col gap-2 sm:flex-row sm:items-stretch">
                  {c.steps.map((s, i) => {
                    const state = stepState(s, known);
                    const prov = s.model.split("/")[0] ?? "gemini";
                    const modelShort = s.model.includes("/")
                      ? s.model.slice(s.model.indexOf("/") + 1)
                      : s.model;
                    const modelInfo = modelsById.get(s.model);
                    const dotColor =
                      modelInfo?.status === "limited"
                        ? "bg-warn"
                        : modelInfo?.status === "down"
                          ? "bg-bad"
                          : "bg-ok";

                    return (
                      <Fragment key={s.model}>
                        <button
                          type="button"
                          onClick={() => handleSelect(c)}
                          title={
                            state === "gone"
                              ? "This model left the catalog"
                              : state === "unknown"
                                ? "This model is not in the catalog on this host"
                                : s.model
                          }
                          className={`flex min-w-0 flex-1 items-center gap-2.5 rounded-xl border px-3 py-2.5 text-left transition-colors ${
                            state === "ok"
                              ? "border-line-2 bg-panel hover:border-line-3"
                              : "border-bad/45 bg-bad/10"
                          }`}
                        >
                          <span className="w-3 shrink-0 text-[11px] font-semibold text-fg-3 num">
                            {i + 1}
                          </span>
                          <ProviderLogo
                            kind={prov}
                            name={kindLabel(prov)}
                            profile={profileFor(prov)}
                            size={24}
                          />
                          <div className="min-w-0 flex-1">
                            <p className="truncate text-[10.5px] text-fg-3">{kindLabel(prov)}</p>
                            <p
                              className={`truncate font-mono text-xs font-semibold num ${
                                state === "ok" ? "text-fg" : "text-bad line-through"
                              }`}
                            >
                              {modelShort}
                            </p>
                          </div>
                          {state === "ok" ? (
                            <span className={`size-2 shrink-0 rounded-full ${dotColor}`} aria-hidden />
                          ) : (
                            <span className="shrink-0 rounded border border-bad/40 bg-bad/20 px-1.5 py-0.5 text-[10px] font-bold tracking-wide text-bad uppercase">
                              GONE
                            </span>
                          )}
                        </button>
                        {i < c.steps.length - 1 && (
                          <span
                            aria-hidden
                            className="hidden shrink-0 items-center justify-center text-fg-4 sm:flex"
                          >
                            <ArrowRight size={13} />
                          </span>
                        )}
                      </Fragment>
                    );
                  })}
                </div>

                {embedded && (
                  <div className="mt-3 grid grid-cols-2 gap-2 xl:hidden">
                    <Button
                      size="sm"
                      variant="secondary"
                      className="h-9 justify-center"
                      disabled={quickTest.isPending && isTestingThis}
                      onClick={() => quickTest.mutate(c.name)}
                    >
                      <Play size={12} />
                      {quickTest.isPending && isTestingThis ? "Testing…" : "Test"}
                    </Button>
                    <Button
                      size="sm"
                      variant="secondary"
                      className="h-9 justify-center"
                      onClick={() => handleSelect(c)}
                    >
                      Edit steps
                    </Button>
                  </div>
                )}

                {isTestingThis && quickTest.isError && (
                  <p role="alert" className="mt-2 rounded-xl bg-bad/10 px-3 py-2 text-xs text-bad">
                    {errorText(quickTest.error)}
                  </p>
                )}
                {isTestingThis && quickTest.data && (
                  <div className="mt-2">
                    <TestPanel result={quickTest.data} />
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      )}

      {!embedded && (
        <>
          <Dialog
            open={modalEditor !== null}
            onClose={() => setModalEditor(null)}
            title={modalEditor === "new" ? "New combo" : `Edit combo:${modalEditor?.name ?? ""}`}
            width={600}
          >
            {modalEditor !== null && (
              <ComboEditorForm
                key={modalEditor === "new" ? "new" : modalEditor.name}
                initial={modalEditor === "new" ? null : modalEditor}
                models={models.data ?? []}
                supportsStepOver={supportsStepOver}
                existingNames={list.map((c) => c.name)}
                showHeader={false}
                onSaved={() => setModalEditor(null)}
                onCancel={() => setModalEditor(null)}
              />
            )}
          </Dialog>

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
      )}
    </>
  );

  if (embedded) {
    return (
      <section className="panel flex min-w-0 flex-col p-[18px] sm:p-5" aria-labelledby="combos-title">
        <div className="mb-3.5 flex flex-wrap items-baseline justify-between gap-2">
          <div className="flex flex-wrap items-baseline gap-2">
            <h2 id="combos-title" className="text-[15px] font-semibold text-fg">
              Fallback combos
            </h2>
            <span className="hidden text-xs text-fg-3 sm:inline">Ordered cascades tried left to right</span>
          </div>
          <span className="text-xs text-fg-3 num">
            {list.length} {list.length === 1 ? "chain" : "chains"} active
          </span>
        </div>
        {body}
      </section>
    );
  }

  return body;
}
