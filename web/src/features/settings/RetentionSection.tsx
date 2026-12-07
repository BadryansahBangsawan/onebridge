import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { type AgySettings, api, type RetentionSettings } from "../../lib/api";
import { settingQuery } from "../../lib/queries";
import { useOnce } from "../../lib/useOnce";
import { Field, TextInput } from "../../ui/Fields";
import { Segmented } from "../../ui/Segmented";
import { Skeleton } from "../../ui/States";
import { agyErrors, retentionErrors } from "./form";
import { FormFooter, LoadError, Section } from "./Section";

const REQ_PRESETS = [
  { value: "7", label: "7 d" },
  { value: "14", label: "14 d" },
  { value: "30", label: "30 d" },
] as const;

const EVT_PRESETS = [
  { value: "7", label: "7 d" },
  { value: "30", label: "30 d" },
  { value: "90", label: "90 d" },
] as const;

const BACKUP_PRESETS = [
  { value: "7", label: "7" },
  { value: "14", label: "14" },
  { value: "30", label: "30" },
] as const;

export function RetentionSection() {
  const q = useQuery(settingQuery("retention"));
  return (
    <Section id="retention" title="Retention" description="Older rows are pruned automatically every night.">
      {q.isPending ? (
        <Skeleton className="h-24" />
      ) : q.isError ? (
        <LoadError error={q.error} onRetry={() => q.refetch()} retrying={q.isFetching} />
      ) : (
        <RetentionForm initial={q.data} />
      )}
    </Section>
  );
}

function mergePreset(
  presets: readonly { value: string; label: string }[],
  current: number,
  suffix: string,
): { value: string; label: string }[] {
  const s = String(current);
  if (presets.some((p) => p.value === s)) return [...presets];
  return [...presets, { value: s, label: `${s}${suffix}` }].sort((a, b) => Number(a.value) - Number(b.value));
}

function RetentionForm({ initial }: { initial: RetentionSettings }) {
  const qc = useQueryClient();
  const [draft, setDraft] = useState(initial);
  const [attempted, setAttempted] = useState(false);
  const errors = retentionErrors(draft);
  const save = useMutation({
    mutationFn: () => api.settings.put("retention", draft),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["settings", "retention"] }),
  });
  const sendSave = useOnce(() => save.mutateAsync());

  const update = (patch: Partial<RetentionSettings>) => {
    setDraft({ ...draft, ...patch });
    save.reset();
  };

  function submit(e: FormEvent) {
    e.preventDefault();
    setAttempted(true);
    if (Object.keys(errors).length === 0) void sendSave();
  }

  return (
    <form onSubmit={submit} noValidate>
      <div className="flex flex-col gap-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <span className="text-[13px] font-medium text-fg-2">Request logs</span>
          <Segmented
            size="sm"
            surface="inset"
            ariaLabel="Request logs retention"
            value={String(draft.request_days)}
            onChange={(v) => update({ request_days: Number(v) })}
            options={mergePreset(REQ_PRESETS, initial.request_days, " d")}
          />
        </div>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <span className="text-[13px] font-medium text-fg-2">Events</span>
          <Segmented
            size="sm"
            surface="inset"
            ariaLabel="Events retention"
            value={String(draft.events_days)}
            onChange={(v) => update({ events_days: Number(v) })}
            options={mergePreset(EVT_PRESETS, initial.events_days, " d")}
          />
        </div>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <span className="text-[13px] font-medium text-fg-2">Backups kept</span>
          <Segmented
            size="sm"
            surface="inset"
            ariaLabel="Backups kept"
            value={String(draft.backup_keep)}
            onChange={(v) => update({ backup_keep: Number(v) })}
            options={mergePreset(BACKUP_PRESETS, initial.backup_keep, "")}
          />
        </div>
      </div>

      {attempted && (errors.request_days || errors.events_days || errors.backup_keep) && (
        <p role="alert" className="mt-2 text-xs text-bad">
          {errors.request_days ?? errors.events_days ?? errors.backup_keep}
        </p>
      )}

      <FormFooter saved={save.isSuccess} error={save.error} pending={save.isPending} submit />
    </form>
  );
}

export function AgySection() {
  const q = useQuery(settingQuery("agy"));
  return (
    <Section
      id="agy"
      title="agy reserve"
      description="Quota kept back from the agy pool so interactive use doesn't starve."
    >
      {q.isPending ? (
        <Skeleton className="h-20" />
      ) : q.isError ? (
        <LoadError error={q.error} onRetry={() => q.refetch()} retrying={q.isFetching} />
      ) : (
        <AgyForm initial={q.data} />
      )}
    </Section>
  );
}

function AgyForm({ initial }: { initial: AgySettings }) {
  const qc = useQueryClient();
  const [draft, setDraft] = useState(initial);
  const [attempted, setAttempted] = useState(false);
  const errors = agyErrors(draft);
  const save = useMutation({
    mutationFn: () => api.settings.put("agy", draft),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["settings", "agy"] }),
  });
  const sendSave = useOnce(() => save.mutateAsync());

  function submit(e: FormEvent) {
    e.preventDefault();
    setAttempted(true);
    if (Object.keys(errors).length === 0) void sendSave();
  }

  return (
    <form onSubmit={submit} noValidate>
      <Field
        label="Reserve (%)"
        error={attempted ? errors.reserve_percent : undefined}
        hint="0–50. Accounts drain smoothly before hitting this quota share."
      >
        {({ id, described, invalid }) => (
          <TextInput
            id={id}
            described={described}
            invalid={invalid}
            type="number"
            min={0}
            max={50}
            value={draft.reserve_percent}
            onChange={(e) => {
              setDraft({ reserve_percent: Number(e.target.value) });
              save.reset();
            }}
            className="sm:max-w-[140px]"
          />
        )}
      </Field>
      <FormFooter saved={save.isSuccess} error={save.error} pending={save.isPending} submit />
    </form>
  );
}
