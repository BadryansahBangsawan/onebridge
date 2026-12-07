import { useMutation, useQueryClient } from "@tanstack/react-query";
import { RotateCcw } from "lucide-react";
import { type FormEvent, useEffect, useState } from "react";
import { adminExtras, type ModelWithOverride } from "../../lib/adminExtras";
import type { Cap } from "../../lib/api";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { Field, TextInput } from "../../ui/Fields";
import { Segmented } from "../../ui/Segmented";
import { errorText } from "../../ui/States";
import { draftFromModel, type OverrideDraft, overrideErrors, overridePatch } from "./override";

const CAP_OPTIONS: readonly { value: Cap; label: string }[] = [
  { value: "yes", label: "Yes" },
  { value: "no", label: "No" },
  { value: "unknown", label: "Unknown" },
];

const CAP_ROWS: readonly { key: "tools" | "vision" | "reasoning"; label: string }[] = [
  { key: "tools", label: "Tools" },
  { key: "vision", label: "Vision" },
  { key: "reasoning", label: "Reasoning" },
];

export function ModelOverride({ model }: { model: ModelWithOverride }) {
  const qc = useQueryClient();
  const [draft, setDraft] = useState<OverrideDraft>(() => draftFromModel(model));
  const [attempted, setAttempted] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);

  const modelSyncKey = `${model.id}|${model.display ?? ""}|${model.context ?? ""}|${model.caps?.tools ?? ""}|${model.caps?.vision ?? ""}|${model.caps?.reasoning ?? ""}|${Boolean(model.overridden)}`;

  // biome-ignore lint/correctness/useExhaustiveDependencies: sync form when server values change after save/reset
  useEffect(() => {
    setDraft(draftFromModel(model));
    setAttempted(false);
  }, [modelSyncKey]);

  const errors = overrideErrors(draft);

  const save = useMutation({
    mutationFn: () =>
      adminExtras.models.patchOverride(model.provider, model.upstream_id, overridePatch(draft)),
    onSuccess: () => {
      setNotice("Override saved.");
      void qc.invalidateQueries({ queryKey: ["models"] });
    },
  });

  const reset = useMutation({
    mutationFn: () => adminExtras.models.resetOverride(model.provider, model.upstream_id),
    onSuccess: () => {
      setNotice("Reset to synced values.");
      void qc.invalidateQueries({ queryKey: ["models"] });
    },
  });

  const sendSave = useOnce(() => save.mutateAsync());
  const sendReset = useOnce(() => reset.mutateAsync());
  const busy = save.isPending || reset.isPending;

  function update(patch: Partial<OverrideDraft>) {
    setDraft((prev) => ({ ...prev, ...patch }));
    setNotice(null);
    save.reset();
    reset.reset();
  }

  function submit(e: FormEvent) {
    e.preventDefault();
    setAttempted(true);
    setNotice(null);
    if (Object.keys(errors).length > 0) return;
    void sendSave();
  }

  const activeError = save.error ?? reset.error;

  return (
    <form onSubmit={submit} noValidate className="flex flex-col gap-3.5">
      <p className="text-xs leading-relaxed text-fg-3">
        {model.overridden
          ? "Manual overrides are active for this model and win over catalog sync."
          : "Override display name, context window or capabilities. Manual values win over catalog sync."}
      </p>

      <Field label="Display name" hint="Leave blank to clear display override.">
        {({ id, described }) => (
          <TextInput
            id={id}
            described={described}
            value={draft.display}
            onChange={(e) => update({ display: e.target.value })}
            placeholder={model.upstream_id}
            autoComplete="off"
          />
        )}
      </Field>

      <Field
        label="Context window"
        hint="Tokens. Leave blank to clear."
        error={attempted ? errors.context : undefined}
      >
        {({ id, described, invalid }) => (
          <TextInput
            id={id}
            described={described}
            invalid={invalid}
            inputMode="numeric"
            value={draft.context}
            onChange={(e) => update({ context: e.target.value })}
            placeholder="e.g. 128000"
            autoComplete="off"
            className="num"
          />
        )}
      </Field>

      <div className="flex flex-col gap-2">
        <span className="text-[13px] font-medium text-fg-2">Capabilities</span>
        <div className="flex flex-col gap-2 rounded-2xl border border-line bg-panel-2 p-2.5">
          {CAP_ROWS.map((row) => (
            <div key={row.key} className="flex items-center justify-between gap-2">
              <span className="text-xs font-medium text-fg-2">{row.label}</span>
              <Segmented
                size="sm"
                surface="panel"
                ariaLabel={`${row.label} capability`}
                value={draft[row.key]}
                onChange={(val) => update({ [row.key]: val })}
                options={CAP_OPTIONS}
              />
            </div>
          ))}
        </div>
      </div>

      {notice && (
        <p role="status" className="rounded-xl bg-ok/10 px-3 py-2 text-xs text-ok">
          {notice}
        </p>
      )}
      {activeError != null && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-xs text-bad">
          {errorText(activeError)}
        </p>
      )}

      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3">
        {model.overridden ? (
          <Button
            size="sm"
            variant="secondary"
            onClick={() => void sendReset()}
            disabled={busy}
            busy={reset.isPending}
          >
            <RotateCcw size={12} />
            {reset.isPending ? "Resetting…" : "Reset to synced"}
          </Button>
        ) : (
          <span />
        )}
        <Button size="sm" variant="primary" type="submit" disabled={busy} busy={save.isPending}>
          {save.isPending ? "Saving…" : "Save override"}
        </Button>
      </div>
    </form>
  );
}
