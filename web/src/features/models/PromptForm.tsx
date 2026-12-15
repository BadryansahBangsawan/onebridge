import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Check, Eye, Trash2 } from "lucide-react";
import { useEffect, useState } from "react";
import { ApiError, api, type PromptMode, type PromptTargetKind, type SystemPrompt } from "../../lib/api";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { Field, Select, TextArea, TextInput } from "../../ui/Fields";
import { errorText } from "../../ui/States";
import { Toggle } from "../../ui/Toggle";
import {
  draftFromPrompt,
  EMPTY_PROMPT,
  PROMPT_MAX,
  PROMPT_MODE_HINT,
  PROMPT_MODE_LABEL,
  type PromptDraft,
  type PromptSources,
  promptBody,
  promptErrors,
  promptTargets,
  TARGET_KIND_LABEL,
} from "./prompt";

const KINDS: PromptTargetKind[] = ["model", "combo", "auto", "provider"];
const MODES: PromptMode[] = ["prepend", "append", "replace"];
const VARIABLES = ["{{date}}", "{{model}}", "{{provider}}"] as const;

export interface FixedScopeOption {
  value: "model" | "provider";
  label: string;
}

/** Write or edit one prompt. Fixed-target mode is the model inspector; free mode is the list dialog. */
export function PromptForm({
  initial,
  fixedTarget,
  scopeOptions,
  activeScope,
  onScopeChange,
  sources,
  onSaved,
  onDirtyChange,
}: {
  initial: SystemPrompt | null;
  fixedTarget?: { kind: PromptTargetKind; target: string };
  scopeOptions?: readonly FixedScopeOption[];
  activeScope?: "model" | "provider";
  onScopeChange?: (scope: "model" | "provider") => void;
  sources: PromptSources;
  onSaved?: (p: SystemPrompt) => void;
  onDirtyChange?: (dirty: boolean) => void;
}) {
  const qc = useQueryClient();
  const baseline: PromptDraft = fixedTarget
    ? {
        ...EMPTY_PROMPT,
        ...(initial ? draftFromPrompt(initial) : {}),
        target_kind: fixedTarget.kind,
        target: fixedTarget.target,
      }
    : initial
      ? draftFromPrompt(initial)
      : EMPTY_PROMPT;
  const [draft, setDraft] = useState<PromptDraft>(() => ({ ...baseline }));
  const dirty =
    draft.target_kind !== baseline.target_kind ||
    draft.target !== baseline.target ||
    draft.mode !== baseline.mode ||
    draft.text !== baseline.text ||
    draft.enabled !== baseline.enabled;

  useEffect(() => {
    onDirtyChange?.(dirty);
  }, [dirty, onDirtyChange]);
  const [attempted, setAttempted] = useState(false);
  const [preview, setPreview] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [savedNotice, setSavedNotice] = useState(false);
  const errors = promptErrors(draft);
  const targets = fixedTarget ? [] : promptTargets(draft.target_kind, sources);

  const save = useMutation({
    mutationFn: () =>
      initial
        ? api.systemPrompts.update(initial.id, promptBody(draft))
        : api.systemPrompts.create(promptBody(draft)),
    onSuccess: (p) => {
      void qc.invalidateQueries({ queryKey: ["system-prompts"] });
      setAttempted(false);
      setSavedNotice(true);
      onSaved?.(p);
    },
  });

  const remove = useMutation({
    mutationFn: () => {
      if (!initial) throw new Error("No prompt to delete");
      return api.systemPrompts.remove(initial.id);
    },
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["system-prompts"] });
      setConfirmDelete(false);
      setSavedNotice(false);
    },
  });

  const blocked = !!errors.target || !!errors.text;

  function updateDraft(patch: Partial<PromptDraft>) {
    setDraft((prev) => ({ ...prev, ...patch }));
    setSavedNotice(false);
    save.reset();
  }

  function insertVar(token: string) {
    setSavedNotice(false);
    setDraft((prev) => ({
      ...prev,
      text: prev.text
        ? `${prev.text}${prev.text.endsWith(" ") || prev.text.endsWith("\n") ? "" : " "}${token}`
        : token,
    }));
  }

  const resolvedPreview = draft.text
    .replaceAll("{{date}}", new Date().toISOString().slice(0, 10))
    .replaceAll("{{model}}", fixedTarget?.target || draft.target || "model")
    .replaceAll(
      "{{provider}}",
      (fixedTarget?.target || draft.target || "provider").split("/")[0] ?? "provider",
    );

  return (
    <div className={`flex flex-col gap-3.5 ${fixedTarget ? "flex-1" : ""}`}>
      {fixedTarget ? (
        <div className="grid grid-cols-2 gap-2.5">
          {scopeOptions && activeScope && onScopeChange ? (
            <Field label="Applies to">
              {({ id }) => (
                <Select
                  id={id}
                  value={activeScope}
                  onChange={(e) => onScopeChange(e.target.value as "model" | "provider")}
                  className="h-[38px] rounded-[11px] text-[13px]"
                >
                  {scopeOptions.map((opt) => (
                    <option key={opt.value} value={opt.value}>
                      {opt.label}
                    </option>
                  ))}
                </Select>
              )}
            </Field>
          ) : (
            <div className="flex flex-col gap-[7px]">
              <span className="text-[13px] font-medium text-fg-2">Applies to</span>
              <div className="flex h-[38px] items-center rounded-[11px] border border-line-2 bg-panel-2 px-3 text-[13px] text-fg">
                This model
              </div>
            </div>
          )}
          <Field label="Injection mode">
            {({ id }) => (
              <Select
                id={id}
                value={draft.mode}
                onChange={(e) => updateDraft({ mode: e.target.value as PromptMode })}
                className="h-[38px] rounded-[11px] text-[13px]"
              >
                {MODES.map((m) => (
                  <option key={m} value={m}>
                    {PROMPT_MODE_LABEL[m]}
                  </option>
                ))}
              </Select>
            )}
          </Field>
        </div>
      ) : (
        <>
          <div className="grid grid-cols-1 gap-4 sm:grid-cols-[150px_1fr]">
            <Field label="Applies to">
              {({ id }) => (
                <Select
                  id={id}
                  value={draft.target_kind}
                  onChange={(e) =>
                    updateDraft({ target_kind: e.target.value as PromptTargetKind, target: "" })
                  }
                >
                  {KINDS.map((k) => (
                    <option key={k} value={k}>
                      {TARGET_KIND_LABEL[k]}
                    </option>
                  ))}
                </Select>
              )}
            </Field>
            <Field
              label={TARGET_KIND_LABEL[draft.target_kind]}
              error={attempted ? errors.target : undefined}
              hint={
                draft.target_kind === "model"
                  ? "The canonical id, e.g. gemini/gemini-4-neon."
                  : draft.target_kind === "combo"
                    ? "The combo's name without the combo: prefix."
                    : draft.target_kind === "auto"
                      ? "One of the auto/* profiles."
                      : "The provider kind, e.g. gemini."
              }
            >
              {({ id, described, invalid }) => (
                <>
                  <TextInput
                    id={id}
                    described={described}
                    invalid={invalid}
                    list={`${id}-targets`}
                    value={draft.target}
                    onChange={(e) => updateDraft({ target: e.target.value })}
                    autoComplete="off"
                    spellCheck={false}
                    placeholder={draft.target_kind === "auto" ? "auto/coding" : ""}
                  />
                  <datalist id={`${id}-targets`}>
                    {targets.map((t) => (
                      <option key={t} value={t} />
                    ))}
                  </datalist>
                </>
              )}
            </Field>
          </div>
          <Field label="Injection mode" hint={PROMPT_MODE_HINT[draft.mode]}>
            {({ id, described }) => (
              <Select
                id={id}
                described={described}
                value={draft.mode}
                onChange={(e) => updateDraft({ mode: e.target.value as PromptMode })}
              >
                {MODES.map((m) => (
                  <option key={m} value={m}>
                    {PROMPT_MODE_LABEL[m]}
                  </option>
                ))}
              </Select>
            )}
          </Field>
        </>
      )}

      <div className={`flex flex-col gap-2 ${fixedTarget ? "flex-1" : ""}`}>
        {fixedTarget ? (
          <div className="flex flex-1 flex-col gap-1.5">
            <label htmlFor="fixed-model-prompt" className="sr-only">
              System prompt
            </label>
            <TextArea
              id="fixed-model-prompt"
              invalid={attempted && !!errors.text}
              rows={10}
              value={draft.text}
              onChange={(e) => updateDraft({ text: e.target.value })}
              spellCheck={false}
              placeholder="You are a coding assistant. Answer in the language the user writes in."
              className="min-h-[210px] flex-1 rounded-[14px] border-lime/35 bg-well p-3.5 text-[13px] leading-relaxed text-fg focus:border-lime"
            />
            {attempted && errors.text && (
              <p role="alert" className="text-xs text-bad">
                {errors.text}
              </p>
            )}
          </div>
        ) : (
          <Field label="Prompt" error={attempted ? errors.text : undefined}>
            {({ id, described, invalid }) => (
              <TextArea
                id={id}
                described={described}
                invalid={invalid}
                rows={9}
                value={draft.text}
                onChange={(e) => updateDraft({ text: e.target.value })}
                spellCheck={false}
                placeholder="You are a coding assistant. Answer in the language the user writes in."
                className="min-h-[220px] rounded-[14px] border-lime/30 bg-well p-3.5 text-[13px] leading-relaxed text-fg focus:border-lime"
              />
            )}
          </Field>
        )}
        <div className="flex items-center justify-between gap-1.5">
          <div className="flex min-w-0 flex-wrap items-center gap-1">
            {VARIABLES.map((token) => (
              <button
                key={token}
                type="button"
                onClick={() => insertVar(token)}
                className="inline-flex h-[26px] shrink-0 items-center rounded-[8px] border border-line-2 bg-panel-2 px-2 font-mono text-[11px] font-medium text-fg-2 transition-colors hover:border-line-3 hover:bg-raise hover:text-fg"
              >
                {token}
              </button>
            ))}
          </div>
          <span className="shrink-0 text-[11px] text-fg-3 num">
            {draft.text.length.toLocaleString()} / {PROMPT_MAX.toLocaleString()}
          </span>
        </div>
      </div>

      {preview && (
        <div className="rounded-[14px] border border-line bg-well px-3.5 py-2.5">
          <p className="mb-1 text-[10.5px] font-medium text-fg-3 uppercase">Resolved preview</p>
          <p className="whitespace-pre-wrap text-xs leading-relaxed text-fg-2">
            {resolvedPreview || "Prompt is empty."}
          </p>
        </div>
      )}

      <div className="flex items-center justify-between gap-2.5 py-0.5">
        <div className="flex items-center gap-2.5">
          <Toggle
            checked={draft.enabled}
            onChange={(enabled) => updateDraft({ enabled })}
            label="Apply this prompt"
          />
          <span className="text-[13px] font-semibold text-fg">Enabled</span>
        </div>
        <div className="flex min-w-0 items-center gap-2">
          <span className="truncate text-xs text-fg-3">
            {initial
              ? `v${initial.version} · ${fixedTarget?.kind === "model" ? "overrides provider" : "provider default"}`
              : fixedTarget?.kind === "model"
                ? "Overrides provider prompt"
                : "Applies to matching calls"}
          </span>
          {initial && fixedTarget && (
            <button
              type="button"
              onClick={() => setConfirmDelete(true)}
              aria-label="Delete prompt"
              title="Delete prompt"
              className="grid size-7 shrink-0 place-items-center rounded-lg text-fg-3 transition-colors hover:bg-bad/15 hover:text-bad"
            >
              <Trash2 size={13} />
            </button>
          )}
        </div>
      </div>

      {savedNotice && !save.isPending && (
        <p role="status" className="rounded-xl bg-ok/10 px-3 py-2 text-xs text-ok">
          Prompt saved{initial ? ` (v${initial.version})` : ""}.
        </p>
      )}

      {save.isError && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
          {save.error instanceof ApiError && save.error.code === "prompt_exists"
            ? "This target already has a prompt. Edit the existing one instead."
            : `Couldn't save the prompt. ${errorText(save.error)}`}
        </p>
      )}

      <div className="mt-auto flex items-center gap-2 pt-1">
        <Button
          variant="secondary"
          className="h-10 rounded-[12px] bg-panel-2 px-4 text-[13px]"
          onClick={() => setPreview((v) => !v)}
        >
          <Eye size={14} />
          {preview ? "Hide" : "Preview"}
        </Button>
        <Button
          variant="primary"
          className="h-10 flex-1 rounded-[12px] text-[13px]"
          onClick={() => {
            setAttempted(true);
            if (!blocked) save.mutate();
          }}
          disabled={save.isPending}
          busy={save.isPending}
        >
          <Check size={14} />
          {save.isPending ? "Saving…" : "Save prompt"}
        </Button>
      </div>

      {initial && fixedTarget && (
        <div className="flex items-center justify-between gap-2 border-t border-line pt-3 text-xs">
          <span className="text-fg-3">Active prompt version</span>
          <span className="font-medium text-[#60a5fa] num">
            v{initial.version} · {PROMPT_MODE_LABEL[initial.mode]}
            {initial.enabled ? "" : " (disabled)"}
          </span>
        </div>
      )}

      <ConfirmDialog
        open={confirmDelete}
        onClose={() => setConfirmDelete(false)}
        title="Delete system prompt?"
        body={
          <>
            The prompt for <span className="num">{fixedTarget?.target ?? draft.target}</span> stops applying
            on the next request.
          </>
        }
        confirmLabel="Delete prompt"
        onConfirm={() => remove.mutateAsync()}
      />
    </div>
  );
}
