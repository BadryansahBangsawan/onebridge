import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import type { TelegramSettingsWithQuota } from "../../lib/adminExtras";
import { api, type R2Settings } from "../../lib/api";
import { settingQuery } from "../../lib/queries";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { Field, TextInput } from "../../ui/Fields";
import { errorText, Skeleton } from "../../ui/States";
import { Toggle } from "../../ui/Toggle";
import {
  type NormalizedTelegramSettings,
  normalizeR2,
  normalizeTelegram,
  r2Body,
  r2Errors,
  telegramBody,
  telegramErrors,
} from "./form";
import { FormFooter, LoadError, SecretField, Section } from "./Section";

export function TelegramSection() {
  const q = useQuery(settingQuery("telegram"));
  return (
    <Section
      id="telegram"
      title="Telegram"
      description="New models, quota warnings and failures can arrive in one chat."
    >
      {q.isPending ? (
        <Skeleton className="h-28" />
      ) : q.isError ? (
        <LoadError error={q.error} onRetry={() => q.refetch()} retrying={q.isFetching} />
      ) : (
        <TelegramForm initial={q.data} />
      )}
    </Section>
  );
}

function TelegramForm({ initial }: { initial: Partial<TelegramSettingsWithQuota> }) {
  const qc = useQueryClient();
  const safeInitial = normalizeTelegram(initial);
  const [draft, setDraft] = useState<NormalizedTelegramSettings>(() => safeInitial);
  const [token, setToken] = useState("");
  const [attempted, setAttempted] = useState(false);
  const errors = telegramErrors(draft);
  const save = useMutation({
    mutationFn: () => api.settings.put("telegram", telegramBody(draft, token)),
    onSuccess: () => {
      setToken("");
      void qc.invalidateQueries({ queryKey: ["settings", "telegram"] });
    },
  });
  const sendSave = useOnce(() => save.mutateAsync());
  const test = useMutation({ mutationFn: api.settings.telegramTest });

  function submit(e: FormEvent) {
    e.preventDefault();
    setAttempted(true);
    if (Object.keys(errors).length === 0) void sendSave();
  }

  return (
    <form onSubmit={submit} noValidate>
      <div className="flex flex-col gap-4">
        <div className="flex items-center justify-between gap-4 rounded-xl border border-line-2 bg-panel-2 px-3 py-2.5">
          <div>
            <p className="text-[13px] font-medium">Notifications</p>
            <p className="text-xs text-fg-3">Send summaries and warnings to this chat.</p>
          </div>
          <Toggle
            checked={draft.enabled}
            onChange={(enabled) => {
              setDraft({ ...draft, enabled });
              save.reset();
            }}
            label="Send Telegram notifications"
          />
        </div>
        <Field label="Chat id" hint="Numeric id, or @channel for a public channel the bot is in.">
          {({ id, described }) => (
            <TextInput
              id={id}
              described={described}
              value={draft.chat_id}
              onChange={(e) => {
                setDraft({ ...draft, chat_id: e.target.value });
                save.reset();
              }}
              placeholder="-1001234567890 or @channel"
              autoComplete="off"
              spellCheck={false}
            />
          )}
        </Field>
        <Field
          label="Quota low threshold (%)"
          hint="1–50. Warn when a quota bucket drops to or below this share."
          error={attempted ? errors.quota_low_percent : undefined}
        >
          {({ id, described, invalid }) => (
            <TextInput
              id={id}
              described={described}
              invalid={invalid}
              type="number"
              min={1}
              max={50}
              value={Number.isFinite(draft.quota_low_percent) ? draft.quota_low_percent : ""}
              onChange={(e) => {
                setDraft({
                  ...draft,
                  quota_low_percent: e.target.value === "" ? Number.NaN : Number(e.target.value),
                });
                save.reset();
              }}
              className="sm:max-w-[140px] num"
            />
          )}
        </Field>
        <SecretField
          label="Bot token"
          set={safeInitial.bot_token_set}
          hint={safeInitial.bot_token_hint}
          value={token}
          onChange={(v) => {
            setToken(v);
            save.reset();
          }}
        />
        {test.data && (
          <p
            role="status"
            className={`rounded-xl px-3 py-2 text-[13px] ${test.data.ok ? "bg-ok/10 text-ok" : "bg-bad/10 text-bad"}`}
          >
            {test.data.ok ? "Test message sent." : `Test failed. ${test.data.error ?? ""}`}
          </p>
        )}
        {test.isError && (
          <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
            Couldn't reach Telegram.
          </p>
        )}
      </div>
      <div className="mt-4 flex flex-wrap items-center justify-end gap-3 border-t border-line pt-4">
        <Button
          size="sm"
          variant="secondary"
          onClick={() => test.mutate()}
          disabled={test.isPending}
          busy={test.isPending}
        >
          {test.isPending ? "Testing…" : "Send test"}
        </Button>
        <Button variant="primary" type="submit" disabled={save.isPending} busy={save.isPending}>
          {save.isPending ? "Saving…" : "Save"}
        </Button>
        {save.isSuccess && (
          <span role="status" className="text-xs text-ok">
            Saved
          </span>
        )}
      </div>
      {save.isError && (
        <p role="alert" className="mt-2 text-xs text-bad">
          Couldn't save Telegram settings. {errorText(save.error)}
        </p>
      )}
    </form>
  );
}

export function R2Section() {
  const q = useQuery(settingQuery("r2"));
  return (
    <Section
      id="r2"
      title="Cloudflare R2"
      description="Off-site backup of the database. Only the database goes up; the master key never does."
    >
      {q.isPending ? (
        <Skeleton className="h-40" />
      ) : q.isError ? (
        <LoadError error={q.error} onRetry={() => q.refetch()} retrying={q.isFetching} />
      ) : (
        <R2Form initial={q.data} />
      )}
    </Section>
  );
}

function R2Form({ initial }: { initial: Partial<R2Settings> }) {
  const qc = useQueryClient();
  const safeInitial = normalizeR2(initial);
  const [draft, setDraft] = useState<R2Settings>(() => safeInitial);
  const [secret, setSecret] = useState("");
  const [attempted, setAttempted] = useState(false);
  const errors = r2Errors(draft);
  const save = useMutation({
    mutationFn: () => api.settings.put("r2", r2Body(draft, secret)),
    onSuccess: () => {
      setSecret("");
      void qc.invalidateQueries({ queryKey: ["settings", "r2"] });
    },
  });
  const sendSave = useOnce(() => save.mutateAsync());

  const update = (patch: Partial<R2Settings>) => {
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
      <div className="flex flex-col gap-4">
        <div className="flex items-center justify-between gap-4 rounded-xl border border-line-2 bg-panel-2 px-3 py-2.5">
          <div>
            <p className="text-[13px] font-medium">Backups</p>
            <p className="text-xs text-fg-3">Upload on schedule and keep the newest N.</p>
          </div>
          <Toggle
            checked={draft.enabled}
            onChange={(enabled) => update({ enabled })}
            label="Upload backups to R2"
          />
        </div>
        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
          <Field label="Account id" error={attempted ? errors.account_id : undefined}>
            {({ id, described, invalid }) => (
              <TextInput
                id={id}
                described={described}
                invalid={invalid}
                value={draft.account_id}
                onChange={(e) => update({ account_id: e.target.value })}
                autoComplete="off"
                spellCheck={false}
              />
            )}
          </Field>
          <Field label="Bucket" error={attempted ? errors.bucket : undefined}>
            {({ id, described, invalid }) => (
              <TextInput
                id={id}
                described={described}
                invalid={invalid}
                value={draft.bucket}
                onChange={(e) => update({ bucket: e.target.value })}
                autoComplete="off"
                spellCheck={false}
              />
            )}
          </Field>
          <Field label="Access key id">
            {({ id }) => (
              <TextInput
                id={id}
                value={draft.access_key_id}
                onChange={(e) => update({ access_key_id: e.target.value })}
                autoComplete="off"
                spellCheck={false}
              />
            )}
          </Field>
          <Field label="Prefix" hint="Path inside the bucket, e.g. onebridge/.">
            {({ id, described }) => (
              <TextInput
                id={id}
                described={described}
                value={draft.prefix}
                onChange={(e) => update({ prefix: e.target.value })}
                placeholder="onebridge/"
                autoComplete="off"
                spellCheck={false}
              />
            )}
          </Field>
          <Field label="Keep (days)" error={attempted ? errors.keep_days : undefined}>
            {({ id, described, invalid }) => (
              <TextInput
                id={id}
                described={described}
                invalid={invalid}
                type="number"
                min={1}
                max={60}
                value={draft.keep_days}
                onChange={(e) => update({ keep_days: Number(e.target.value) })}
              />
            )}
          </Field>
        </div>
        <SecretField
          label="Secret access key"
          set={safeInitial.secret_set}
          hint={safeInitial.secret_hint}
          value={secret}
          onChange={(v) => {
            setSecret(v);
            save.reset();
          }}
        />
      </div>
      <FormFooter saved={save.isSuccess} error={save.error} pending={save.isPending} submit />
    </form>
  );
}
