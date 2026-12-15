import { useMutation, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, ArrowRight, GitMerge, Loader2 } from "lucide-react";
import { type FormEvent, useEffect, useRef, useState } from "react";
import { api, type MergeProvidersResponse } from "../../lib/api";
import { providerTitle } from "../../lib/entities";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { Field, TextInput } from "../../ui/Fields";
import {
  classifyMergeError,
  defaultMergeDefaults,
  type MergeErrorField,
  type ProviderGroup,
  validateMergeForm,
} from "./merge";

const DRY_RUN_DEBOUNCE_MS = 200;

export function MergeProvidersDialog({
  group,
  onClose,
  onMerged,
}: {
  group: ProviderGroup | null;
  onClose: () => void;
  onMerged: (res: MergeProvidersResponse, sourceCount: number) => void;
}) {
  const open = group !== null;
  const groupKey = group ? `${group.baseUrl}:${group.providers.map((p) => p.id).join(",")}` : "closed";

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title="Merge providers"
      subtitle={group ? `${group.host} · Combine into one provider with multiple accounts.` : undefined}
      width={620}
      sheetOnMobile
    >
      {group && <MergeForm key={groupKey} group={group} onClose={onClose} onMerged={onMerged} />}
    </Dialog>
  );
}

function MergeForm({
  group,
  onClose,
  onMerged,
}: {
  group: ProviderGroup;
  onClose: () => void;
  onMerged: (res: MergeProvidersResponse, sourceCount: number) => void;
}) {
  const qc = useQueryClient();
  const initialIds = group.providers.map((p) => p.id);
  const initialDefaults = defaultMergeDefaults(group.providers, group.baseUrl);
  const [selectedIds, setSelectedIds] = useState<string[]>(initialIds);
  const [id, setId] = useState<string>(initialDefaults.id);
  const [idTouched, setIdTouched] = useState(false);
  const [display, setDisplay] = useState<string>(initialDefaults.display);
  const [displayTouched, setDisplayTouched] = useState(false);

  const [preview, setPreview] = useState<MergeProvidersResponse | null>(null);
  const [previewError, setPreviewError] = useState<{ field: MergeErrorField; message: string } | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [previewStale, setPreviewStale] = useState(false);
  const [submitError, setSubmitError] = useState<{ field: MergeErrorField; message: string } | null>(null);

  const clientErrors = validateMergeForm({ id, selectedIds });
  const trimmedId = id.trim();
  const trimmedDisplay = display.trim();
  const sourcesKey = selectedIds.join("\0");

  const seqRef = useRef(0);
  const mountedRef = useRef(false);

  // Live debounced dry-run preview (runs right away when opened, debounced while editing).
  // biome-ignore lint/correctness/useExhaustiveDependencies: sourcesKey tracks selectedIds deterministically without array identity churn
  useEffect(() => {
    setSubmitError(null);
    if (clientErrors.id || clientErrors.sources) {
      seqRef.current += 1;
      setPreview(null);
      setPreviewError(null);
      setPreviewLoading(false);
      setPreviewStale(false);
      return;
    }

    const seq = ++seqRef.current;
    setPreviewStale(true);
    const delay = mountedRef.current ? DRY_RUN_DEBOUNCE_MS : 0;
    mountedRef.current = true;

    const timer = setTimeout(() => {
      setPreviewLoading(true);
      void api.providers
        .merge({
          id: trimmedId,
          display: trimmedDisplay || undefined,
          sources: selectedIds,
          dry_run: true,
        })
        .then((res) => {
          if (seq !== seqRef.current) return;
          setPreview(res);
          setPreviewError(null);
          setPreviewStale(false);
          setPreviewLoading(false);
        })
        .catch((err) => {
          if (seq !== seqRef.current) return;
          setPreview(null);
          setPreviewError(classifyMergeError(err));
          setPreviewStale(false);
          setPreviewLoading(false);
        });
    }, delay);

    return () => clearTimeout(timer);
  }, [trimmedId, trimmedDisplay, sourcesKey, clientErrors.id, clientErrors.sources]);

  const merge = useMutation({
    mutationFn: () =>
      api.providers.merge({
        id: trimmedId,
        display: trimmedDisplay || undefined,
        sources: selectedIds,
      }),
    onMutate: () => {
      setSubmitError(null);
    },
    onSuccess: (res) => {
      void qc.invalidateQueries({ queryKey: ["providers"] });
      void qc.invalidateQueries({ queryKey: ["accounts"] });
      void qc.invalidateQueries({ queryKey: ["models"] });
      void qc.invalidateQueries({ queryKey: ["aliases"] });
      void qc.invalidateQueries({ queryKey: ["combos"] });
      void qc.invalidateQueries({ queryKey: ["keys"] });
      void qc.invalidateQueries({ queryKey: ["auto-profiles"] });
      onMerged(res, selectedIds.length);
      onClose();
    },
    onError: (err) => {
      setSubmitError(classifyMergeError(err));
    },
  });

  const runMerge = useOnce(() => merge.mutateAsync());

  function toggleSource(sourceId: string) {
    setSelectedIds((prev) => {
      const nextSet = new Set(prev);
      if (nextSet.has(sourceId)) nextSet.delete(sourceId);
      else nextSet.add(sourceId);
      const ordered = group.providers.map((p) => p.id).filter((pid) => nextSet.has(pid));
      if (ordered.length >= 2) {
        const nextDefaults = defaultMergeDefaults(
          group.providers.filter((p) => nextSet.has(p.id)),
          group.baseUrl,
        );
        if (!idTouched) setId(nextDefaults.id);
        if (!displayTouched) setDisplay(nextDefaults.display);
      }
      return ordered;
    });
  }

  const activeError = submitError ?? previewError;
  const idError = clientErrors.id ?? (activeError?.field === "id" ? activeError.message : undefined);
  const displayError = activeError?.field === "display" ? activeError.message : undefined;
  const sourcesError =
    clientErrors.sources ?? (activeError?.field === "sources" ? activeError.message : undefined);
  const formError = activeError?.field === "form" ? activeError.message : undefined;

  const confirmDisabled =
    merge.isPending ||
    Boolean(clientErrors.id || clientErrors.sources) ||
    previewStale ||
    previewLoading ||
    previewError !== null ||
    preview === null;

  function submit(e: FormEvent) {
    e.preventDefault();
    if (confirmDisabled) return;
    void runMerge();
  }

  return (
    <form id="merge-providers-form" onSubmit={submit} noValidate className="flex flex-col gap-4">
      <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-2">
        <Field label="Target id" error={idError} hint={`Used as the model prefix: ${trimmedId || "<id>"}/*`}>
          {(ids) => (
            <TextInput
              {...ids}
              value={id}
              onChange={(e) => {
                setIdTouched(true);
                setId(e.target.value.toLowerCase());
              }}
              placeholder="freepi-pool"
              autoComplete="off"
              spellCheck={false}
              className="font-mono"
            />
          )}
        </Field>
        <Field label="Display name" error={displayError}>
          {(ids) => (
            <TextInput
              {...ids}
              value={display}
              onChange={(e) => {
                setDisplayTouched(true);
                setDisplay(e.target.value);
              }}
              placeholder="freepi"
              autoComplete="off"
            />
          )}
        </Field>
      </div>

      <fieldset className="flex min-w-0 flex-col gap-2">
        <legend className="text-[13px] font-medium text-fg-2">Providers to merge</legend>
        <div className="divide-y divide-line rounded-xl border border-line-2 bg-panel-2/60">
          {group.providers.map((p) => {
            const checked = selectedIds.includes(p.id);
            return (
              <label
                key={p.id}
                className="flex min-w-0 cursor-pointer items-center justify-between gap-3 px-3.5 py-2.5 text-[13px] transition-colors hover:bg-panel-2"
              >
                <span className="flex min-w-0 items-center gap-2.5">
                  <input
                    type="checkbox"
                    checked={checked}
                    onChange={() => toggleSource(p.id)}
                    className="size-4 shrink-0 rounded accent-lime"
                  />
                  <span className="truncate font-medium text-fg">{providerTitle(p)}</span>
                  <span className="shrink-0 font-mono text-xs text-fg-3">{p.id}/*</span>
                </span>
                <span className="shrink-0 text-xs text-fg-3 num">
                  {p.accounts_total} {p.accounts_total === 1 ? "account" : "accounts"}
                </span>
              </label>
            );
          })}
        </div>
        {sourcesError && (
          <p role="alert" className="text-xs text-bad">
            {sourcesError}
          </p>
        )}
      </fieldset>

      <div className="flex flex-col gap-3 rounded-xl border border-line-2 bg-well p-3.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <p className="text-xs font-semibold tracking-[0.04em] text-fg-2 uppercase">Merge preview</p>
          {(previewLoading || previewStale) && !clientErrors.id && !clientErrors.sources && (
            <span role="status" className="inline-flex items-center gap-1.5 text-xs text-fg-3">
              <Loader2 size={12} className="animate-spin" />
              Updating preview…
            </span>
          )}
        </div>

        {!preview && !previewLoading && !previewStale && (
          <p className="text-xs text-fg-3">
            {idError || sourcesError || formError
              ? "Fix the issue above to preview the merge."
              : "Enter a target id and at least 2 providers to preview."}
          </p>
        )}

        {preview && (
          <div className="flex flex-col gap-3 text-xs">
            <div>
              <p className="font-medium text-fg-2">Accounts to create ({preview.accounts.length})</p>
              {preview.accounts.length > 0 ? (
                <ul className="mt-1.5 flex flex-col gap-1">
                  {preview.accounts.map((acc) => (
                    <li
                      key={`${acc.from}:${acc.label}`}
                      className="flex items-center justify-between gap-2 rounded-lg bg-panel px-2.5 py-1.5 font-mono text-[11.5px] text-fg-2"
                    >
                      <span className="min-w-0 truncate">
                        {acc.label} ← {acc.from}
                      </span>
                    </li>
                  ))}
                </ul>
              ) : (
                <p className="mt-1 text-fg-3">
                  Existing accounts move to <span className="font-mono text-fg-2">{preview.id}</span>.
                </p>
              )}
            </div>

            <div>
              <p className="font-medium text-fg-2">Prefix aliases ({preview.aliases.length})</p>
              <p className="mt-0.5 text-fg-3">Old model names keep working through aliases.</p>
              {preview.aliases.length > 0 && (
                <ul className="mt-1.5 flex flex-col gap-1">
                  {preview.aliases.map((alias) => (
                    <li
                      key={alias.from}
                      className="flex items-center gap-1.5 rounded-lg bg-panel px-2.5 py-1.5 font-mono text-[11.5px] text-fg-2"
                    >
                      <span>
                        {alias.from}/* keeps working as {alias.to}/*
                      </span>
                    </li>
                  ))}
                </ul>
              )}
            </div>

            <div className="flex flex-wrap items-center gap-x-4 gap-y-1 border-t border-line pt-2.5 text-fg-3 num">
              <span>
                Rewritten:{" "}
                <strong className="font-semibold text-fg">
                  {preview.rewritten.keys} {preview.rewritten.keys === 1 ? "API key" : "API keys"}
                </strong>
              </span>
              <span>
                <strong className="font-semibold text-fg">
                  {preview.rewritten.combos} {preview.rewritten.combos === 1 ? "combo" : "combos"}
                </strong>
              </span>
              <span>
                <strong className="font-semibold text-fg">
                  {preview.rewritten.auto_profiles}{" "}
                  {preview.rewritten.auto_profiles === 1 ? "auto profile" : "auto profiles"}
                </strong>
              </span>
              {preview.rewritten.aliases !== undefined && (
                <span>
                  <strong className="font-semibold text-fg">
                    {preview.rewritten.aliases} {preview.rewritten.aliases === 1 ? "alias" : "aliases"}
                  </strong>
                </span>
              )}
            </div>
          </div>
        )}
      </div>

      {preview?.warnings && preview.warnings.length > 0 && (
        <div
          role="note"
          aria-label="Merge warnings"
          className="rounded-xl border border-warn/30 bg-warn/10 px-3.5 py-2.5 text-xs text-warn"
        >
          <ul className="flex flex-col gap-1.5">
            {preview.warnings.map((warning) => (
              <li key={warning} className="flex items-start gap-2 leading-relaxed">
                <AlertTriangle size={13} className="mt-0.5 shrink-0" aria-hidden />
                <span>{warning}</span>
              </li>
            ))}
          </ul>
        </div>
      )}

      {formError && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
          {formError}
        </p>
      )}

      <div className="mt-1 flex flex-wrap items-center justify-end gap-2.5 border-t border-line-2 pt-4">
        <Button variant="ghost" onClick={onClose} disabled={merge.isPending}>
          Cancel
        </Button>
        <Button variant="primary" type="submit" disabled={confirmDisabled} busy={merge.isPending}>
          {merge.isPending ? <Loader2 size={14} className="animate-spin" /> : <GitMerge size={14} />}
          Merge {selectedIds.length} {selectedIds.length === 1 ? "provider" : "providers"}
          {!merge.isPending && <ArrowRight size={13} aria-hidden />}
        </Button>
      </div>
    </form>
  );
}
