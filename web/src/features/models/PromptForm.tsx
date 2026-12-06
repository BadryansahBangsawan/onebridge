import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { ApiError, api, type PromptMode, type PromptTargetKind, type SystemPrompt } from "../../lib/api";
import { Button } from "../../ui/Button";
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

/** Write or edit one prompt. Fixed-target mode is the model panel; free mode is the list dialog. */
export function PromptForm({
  initial,
  fixedTarget,
  sources,
  onSaved,
}: {
  initial: SystemPrompt | null;
  fixedTarget?: { kind: PromptTargetKind; target: string };
  sources: PromptSources;
  onSaved?: (p: SystemPrompt) => void;
}) {
  const qc = useQueryClient();
  const [draft, setDraft] = useState<PromptDraft>(() =>
    fixedTarget
      ? {
          ...EMPTY_PROMPT,
          ...(initial ? draftFromPrompt(initial) : {}),
          target_kind: fixedTarget.kind,
          target: fixedTarget.target,
        }
      : initial
        ? draftFromPrompt(initial)
        : EMPTY_PROMPT,
  );
  const [attempted, setAttempted] = useState(false);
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
      onSaved?.(p);
    },
  });

  const blocked = !!errors.target || !!errors.text;

  return (
    <div className="flex flex-col gap-4">
      {fixedTarget ? (
        <div className="flex flex-wrap items-center gap-2 text-[13px]">
          <span className="rounded-full bg-raise px-2.5 py-1 text-xs font-medium text-fg-2">
            {TARGET_KIND_LABEL[fixedTarget.kind]}
          </span>
          <span className="truncate text-fg-2 num">{fixedTarget.target}</span>
          {initial && <span className="ml-auto text-xs text-fg-3">version {initial.version}</span>}
        </div>
      ) : (
        <div className="grid gap-4 sm:grid-cols-[150px_1fr]">
          <Field label="Applies to">
            {({ id }) => (
              <Select
                id={id}
                value={draft.target_kind}
                onChange={(e) =>
                  setDraft({ ...draft, target_kind: e.target.value as PromptTargetKind, target: "" })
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
                  onChange={(e) => setDraft({ ...draft, target: e.target.value })}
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
      )}

      <Field label="Mode" hint={PROMPT_MODE_HINT[draft.mode]}>
        {({ id, described }) => (
          <Select
            id={id}
            described={described}
            value={draft.mode}
            onChange={(e) => setDraft({ ...draft, mode: e.target.value as PromptMode })}
          >
            {MODES.map((m) => (
              <option key={m} value={m}>
                {PROMPT_MODE_LABEL[m]}
              </option>
            ))}
          </Select>
        )}
      </Field>

      <Field
        label="Prompt"
        error={attempted ? errors.text : undefined}
        hint={`${draft.text.length.toLocaleString()} / ${PROMPT_MAX.toLocaleString()} characters. {{date}}, {{model}} and {{provider}} fill in at request time.`}
      >
        {({ id, described, invalid }) => (
          <TextArea
            id={id}
            described={described}
            invalid={invalid}
            rows={9}
            value={draft.text}
            onChange={(e) => setDraft({ ...draft, text: e.target.value })}
            spellCheck={false}
            placeholder="You are a coding assistant. Answer in the language the user writes in."
            className="font-mono text-[13px] leading-relaxed"
          />
        )}
      </Field>

      <div className="flex items-center justify-between gap-4 rounded-xl border border-line-2 bg-panel-2 px-3 py-2.5">
        <div>
          <p className="text-[13px] font-medium">Enabled</p>
          <p className="text-xs text-fg-3">A disabled prompt is kept but not applied.</p>
        </div>
        <Toggle
          checked={draft.enabled}
          onChange={(enabled) => setDraft({ ...draft, enabled })}
          label="Apply this prompt"
        />
      </div>

      {save.isError && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
          {save.error instanceof ApiError && save.error.code === "prompt_exists"
            ? "This target already has a prompt. Edit the existing one instead."
            : `Couldn't save the prompt. ${errorText(save.error)}`}
        </p>
      )}

      <div className="flex items-center justify-end gap-2">
        <Button
          variant="primary"
          onClick={() => {
            setAttempted(true);
            if (!blocked) save.mutate();
          }}
          disabled={save.isPending}
          busy={save.isPending}
        >
          {save.isPending ? "Saving…" : initial ? "Save prompt" : "Create prompt"}
        </Button>
      </div>
    </div>
  );
}
