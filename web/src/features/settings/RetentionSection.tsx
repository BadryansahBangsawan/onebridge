import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { type AgySettings, api, type RetentionSettings } from "../../lib/api";
import { settingQuery } from "../../lib/queries";
import { Field, TextInput } from "../../ui/Fields";
import { Skeleton } from "../../ui/States";
import { agyErrors, retentionErrors } from "./form";
import { FormFooter, LoadError, Section } from "./Section";

export function RetentionSection() {
  const q = useQuery(settingQuery("retention"));
  return (
    <Section
      id="retention"
      title="Retention"
      description="Request metadata, events and local backups age out on their own."
    >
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

function RetentionForm({ initial }: { initial: RetentionSettings }) {
  const qc = useQueryClient();
  const [draft, setDraft] = useState(initial);
  const [attempted, setAttempted] = useState(false);
  const errors = retentionErrors(draft);
  const save = useMutation({
    mutationFn: () => api.settings.put("retention", draft),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["settings", "retention"] }),
  });

  const update = (patch: Partial<RetentionSettings>) => {
    setDraft({ ...draft, ...patch });
    save.reset();
  };

  return (
    <>
      <div className="grid gap-4 sm:grid-cols-3">
        <Field label="Requests (days)" error={attempted ? errors.request_days : undefined}>
          {({ id, described, invalid }) => (
            <TextInput
              id={id}
              described={described}
              invalid={invalid}
              type="number"
              min={1}
              max={365}
              value={draft.request_days}
              onChange={(e) => update({ request_days: Number(e.target.value) })}
            />
          )}
        </Field>
        <Field label="Events (days)" error={attempted ? errors.events_days : undefined}>
          {({ id, described, invalid }) => (
            <TextInput
              id={id}
              described={described}
              invalid={invalid}
              type="number"
              min={1}
              max={365}
              value={draft.events_days}
              onChange={(e) => update({ events_days: Number(e.target.value) })}
            />
          )}
        </Field>
        <Field label="Backups kept" error={attempted ? errors.backup_keep : undefined}>
          {({ id, described, invalid }) => (
            <TextInput
              id={id}
              described={described}
              invalid={invalid}
              type="number"
              min={1}
              max={60}
              value={draft.backup_keep}
              onChange={(e) => update({ backup_keep: Number(e.target.value) })}
            />
          )}
        </Field>
      </div>
      <FormFooter
        saved={save.isSuccess}
        error={save.error}
        pending={save.isPending}
        onSave={() => {
          setAttempted(true);
          if (Object.keys(errors).length === 0) save.mutate();
        }}
      />
    </>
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

  return (
    <>
      <Field
        label="Reserve (%)"
        error={attempted ? errors.reserve_percent : undefined}
        hint="0–50. Accounts are drained smoothly before they hit this share of quota."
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
            className="sm:max-w-[160px]"
          />
        )}
      </Field>
      <FormFooter
        saved={save.isSuccess}
        error={save.error}
        pending={save.isPending}
        onSave={() => {
          setAttempted(true);
          if (Object.keys(errors).length === 0) save.mutate();
        }}
      />
    </>
  );
}
