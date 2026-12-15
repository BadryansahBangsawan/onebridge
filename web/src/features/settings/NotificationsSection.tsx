import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { CloudUpload, Info, Send } from "lucide-react";
import { type FormEvent, useState } from "react";
import { api, type R2Settings, type RetentionSettings } from "../../lib/api";
import { formatAgo } from "../../lib/format";
import { settingQuery, systemQuery } from "../../lib/queries";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { Field, TextInput } from "../../ui/Fields";
import { Pill } from "../../ui/Pill";
import { Segmented } from "../../ui/Segmented";
import { errorText, Skeleton } from "../../ui/States";
import { Toggle } from "../../ui/Toggle";
import { useDiscardGuard } from "../../ui/useDiscardGuard";
import type { TelegramEventKey, TelegramSettingsV2 } from "./api";
import {
  formatBytes,
  isR2Configured,
  isTelegramConfigured,
  type NormalizedTelegramSettings,
  normalizeR2,
  normalizeTelegram,
  r2Body,
  r2Errors,
  telegramBody,
  telegramErrors,
} from "./form";
import { mergePreset } from "./RetentionSection";
import { LoadError, SecretField, Section } from "./Section";

const TELEGRAM_EVENTS: { key: TelegramEventKey; label: string; hint?: (pct: number) => string }[] = [
  {
    key: "quota_low",
    label: "An account runs low on quota",
    hint: (pct) => `When it drops to ${pct}% or less.`,
  },
  {
    key: "provider_down",
    label: "A provider goes down or comes back",
  },
  {
    key: "pool_eta",
    label: "All accounts of a provider are cooling down",
    hint: () => "With the time the first one is back.",
  },
  {
    key: "new_models",
    label: "New models appear",
  },
  {
    key: "backup_failed",
    label: "A backup fails",
  },
];

export function TelegramSection() {
  const q = useQuery(settingQuery("telegram"));
  const qc = useQueryClient();
  const [setupOpen, setSetupOpen] = useState(false);

  const raw = q.data as Partial<TelegramSettingsV2> | undefined;
  const tg = normalizeTelegram(raw);
  const configured = isTelegramConfigured(tg);

  const toggleEvent = useMutation({
    mutationFn: ({ key, value }: { key: TelegramEventKey; value: boolean }) => {
      const next: NormalizedTelegramSettings = {
        ...tg,
        events: { ...tg.events, [key]: value },
      };
      return api.settings.put("telegram", telegramBody(next, ""));
    },
    onSuccess: (res, vars) => {
      const next = res ?? { ...tg, events: { ...tg.events, [vars.key]: vars.value } };
      qc.setQueryData(["settings", "telegram"], next);
    },
  });

  return (
    <div className="flex flex-col gap-3">
      <Section
        id="telegram"
        title="Telegram"
        description={
          configured
            ? `Sending alerts to ${tg.chat_id || "your chat"} · quota threshold ${tg.quota_low_percent}%.`
            : "Get a message when something needs you. Nothing is sent until you set it up."
        }
        headerAction={
          q.data ? (
            configured ? (
              <div className="flex items-center gap-2">
                <Pill tone={tg.enabled ? "ok" : "neutral"}>{tg.enabled ? "Active" : "Paused"}</Pill>
                <Button variant="secondary" size="sm" onClick={() => setSetupOpen(true)}>
                  Edit
                </Button>
              </div>
            ) : (
              <Button variant="primary" size="sm" onClick={() => setSetupOpen(true)}>
                <Send size={14} />
                Set up Telegram
              </Button>
            )
          ) : undefined
        }
      >
        {q.isPending && <Skeleton className="h-52" />}
        {q.isError && <LoadError error={q.error} onRetry={() => q.refetch()} retrying={q.isFetching} />}
        {q.data && (
          <div className="-mx-5 -mb-5 divide-y divide-line border-t border-line sm:-mx-[22px] sm:-mb-[22px]">
            {TELEGRAM_EVENTS.map((ev) => {
              // Until a chat is set up nothing is sent, so the switches read off;
              // the stored choices stay as they are and come back after setup.
              const checked = configured ? tg.events[ev.key] : false;
              return (
                <div
                  key={ev.key}
                  className={`flex items-center justify-between gap-4 px-5 py-3.5 transition-opacity sm:px-[22px] ${
                    configured ? "" : "opacity-45"
                  }`}
                >
                  <div className="min-w-0 flex-1">
                    <p className="text-[13.5px] font-medium text-fg">{ev.label}</p>
                    {ev.hint && <p className="mt-0.5 text-xs text-fg-3">{ev.hint(tg.quota_low_percent)}</p>}
                  </div>
                  <Toggle
                    checked={checked}
                    disabled={!configured || toggleEvent.isPending}
                    onChange={(value) => toggleEvent.mutate({ key: ev.key, value })}
                    label={ev.label}
                  />
                </div>
              );
            })}
            {(toggleEvent.isSuccess || toggleEvent.isError) && (
              <div className="flex items-center justify-between gap-3 px-5 py-2.5 text-xs sm:px-[22px]">
                {toggleEvent.isError ? (
                  <span role="alert" className="text-bad">
                    Couldn&apos;t save toggle. {errorText(toggleEvent.error)}
                  </span>
                ) : (
                  <span role="status" className="text-ok">
                    Saved
                  </span>
                )}
              </div>
            )}
          </div>
        )}
      </Section>

      {!configured && q.data && (
        <p className="flex items-center gap-2 px-0.5 text-xs text-fg-3">
          <Info size={14} className="shrink-0 text-fg-4" aria-hidden />
          Set up Telegram first to choose which alerts you get. It asks for the bot token and the chat, then
          sends a test message.
        </p>
      )}

      {q.data && (
        <TelegramDialog
          key={setupOpen ? "open" : "closed"}
          open={setupOpen}
          initial={tg}
          configured={configured}
          onClose={() => setSetupOpen(false)}
          onSaved={() => {
            setSetupOpen(false);
            void qc.invalidateQueries({ queryKey: ["settings", "telegram"] });
          }}
        />
      )}
    </div>
  );
}

function TelegramDialog({
  open,
  initial,
  configured,
  onClose,
  onSaved,
}: {
  open: boolean;
  initial: NormalizedTelegramSettings;
  configured: boolean;
  onClose: () => void;
  onSaved: () => void;
}) {
  const [draft, setDraft] = useState<NormalizedTelegramSettings>(() =>
    configured ? initial : { ...initial, enabled: true },
  );
  const [start] = useState(() => ({ ...draft }));
  const [token, setToken] = useState("");
  const [attempted, setAttempted] = useState(false);
  const errors = telegramErrors(draft, token);
  const dirty =
    token.trim() !== "" ||
    draft.enabled !== start.enabled ||
    draft.chat_id.trim() !== start.chat_id.trim() ||
    draft.quota_low_percent !== start.quota_low_percent;
  const { guard, dialog: discardDialog } = useDiscardGuard(dirty);

  const save = useMutation({
    mutationFn: () => api.settings.put("telegram", telegramBody(draft, token)),
    onSuccess: () => {
      setToken("");
      onSaved();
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
    <>
      <Dialog
        open={open}
        onClose={() => guard(onClose)}
        title={configured ? "Telegram settings" : "Set up Telegram"}
        subtitle="New models, quota warnings and failures arrive in one chat."
        width={520}
        footer={
          <>
            <Button
              size="sm"
              variant="secondary"
              onClick={() => test.mutate()}
              disabled={test.isPending || save.isPending}
              busy={test.isPending}
            >
              {test.isPending ? "Testing…" : "Send test"}
            </Button>
            <Button variant="ghost" onClick={() => guard(onClose)} disabled={save.isPending}>
              Cancel
            </Button>
            <Button
              variant="primary"
              type="submit"
              form="telegram-setup-form"
              disabled={save.isPending}
              busy={save.isPending}
            >
              {save.isPending ? "Saving…" : "Save"}
            </Button>
          </>
        }
      >
        <form id="telegram-setup-form" onSubmit={submit} noValidate className="flex flex-col gap-4">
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

          <Field
            label="Chat id"
            hint="Numeric id, or @channel for a public channel the bot is in."
            error={attempted ? errors.chat_id : undefined}
          >
            {({ id, described, invalid }) => (
              <TextInput
                id={id}
                described={described}
                invalid={invalid}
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
            set={initial.bot_token_set}
            hint={initial.bot_token_hint}
            error={attempted ? errors.bot_token : undefined}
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
              Couldn&apos;t reach Telegram.
            </p>
          )}
          {save.isError && (
            <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
              Couldn&apos;t save Telegram settings. {errorText(save.error)}
            </p>
          )}
        </form>
      </Dialog>
      {discardDialog}
    </>
  );
}

const BACKUP_PRESETS = [
  { value: "7", label: "Keep 7" },
  { value: "14", label: "14" },
  { value: "30", label: "30" },
] as const;

export function R2Section() {
  const qc = useQueryClient();
  const r2Query = useQuery(settingQuery("r2"));
  const retentionQuery = useQuery(settingQuery("retention"));
  const system = useQuery(systemQuery);
  const [r2Open, setR2Open] = useState(false);
  const [selectedKeep, setSelectedKeep] = useState<number | null>(null);
  const [lastBackupAttempt, setLastBackupAttempt] = useState<RetentionSettings | null>(null);
  const [backupSaved, setBackupSaved] = useState(false);

  const saveKeep = useMutation({
    mutationFn: (next: RetentionSettings) => api.settings.put("retention", next),
    onMutate: (next) => {
      setBackupSaved(false);
      setLastBackupAttempt(next);
    },
    onSuccess: (res, vars) => {
      const next = (res as RetentionSettings | undefined) ?? vars;
      setSelectedKeep(next.backup_keep);
      setBackupSaved(true);
      qc.setQueryData(["settings", "retention"], next);
    },
  });

  const backupKeep = selectedKeep ?? retentionQuery.data?.backup_keep ?? 7;
  const r2 = r2Query.data ? normalizeR2(r2Query.data) : null;
  const r2Configured = r2 ? isR2Configured(r2) : false;

  const backupSummary = system.data
    ? system.data.last_backup_ms
      ? `Last backup ${formatAgo(system.data.last_backup_ms)} · ${formatBytes(system.data.db_size_bytes)}`
      : `Database ${formatBytes(system.data.db_size_bytes)} · no backup yet`
    : "Nightly snapshot on this host.";

  function pickBackupKeep(val: string) {
    const keep = Number(val);
    setSelectedKeep(keep);
    if (!retentionQuery.data) return;
    saveKeep.mutate({ ...retentionQuery.data, backup_keep: keep });
  }

  return (
    <Section id="backups" title="Backups" description="Copies of the database. Account secrets stay sealed.">
      {(r2Query.isPending || retentionQuery.isPending) && <Skeleton className="h-32" />}
      {(r2Query.isError || retentionQuery.isError) && (
        <LoadError
          error={r2Query.error ?? retentionQuery.error}
          onRetry={() => {
            void r2Query.refetch();
            void retentionQuery.refetch();
          }}
          retrying={r2Query.isFetching || retentionQuery.isFetching}
        />
      )}
      {r2Query.data && retentionQuery.data && r2 && (
        <div className="-mx-5 -mb-5 divide-y divide-line border-t border-line sm:-mx-[22px] sm:-mb-[22px]">
          <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-3.5 sm:px-[22px]">
            <div className="min-w-0 flex-1">
              <p className="text-[13.5px] font-medium text-fg">On this host, every night</p>
              <p className="mt-0.5 text-xs text-fg-3 num">{backupSummary}</p>
            </div>
            <Segmented
              size="sm"
              surface="inset"
              ariaLabel="Backups kept"
              value={String(backupKeep)}
              onChange={pickBackupKeep}
              options={mergePreset(BACKUP_PRESETS, backupKeep, (v) => `Keep ${v}`)}
            />
          </div>

          {(saveKeep.isPending || backupSaved || saveKeep.isError) && (
            <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-2.5 text-xs sm:px-[22px]">
              {saveKeep.isPending ? (
                <span role="status" className="text-fg-3">
                  Saving…
                </span>
              ) : saveKeep.isError ? (
                <>
                  <span role="alert" className="text-bad">
                    Couldn&apos;t save. {errorText(saveKeep.error)}
                  </span>
                  {lastBackupAttempt && (
                    <Button size="sm" onClick={() => saveKeep.mutate(lastBackupAttempt)}>
                      Retry
                    </Button>
                  )}
                </>
              ) : (
                <span role="status" className="text-ok">
                  Saved
                </span>
              )}
            </div>
          )}

          <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-3.5 sm:px-[22px]">
            <div className="min-w-0 flex-1">
              <p className="text-[13.5px] font-medium text-fg">Copy to Cloudflare R2</p>
              <p className="mt-0.5 text-xs text-fg-3">An off-site copy in case this machine dies.</p>
            </div>
            <div className="flex items-center gap-3">
              <span className="text-xs text-fg-3 num">
                {r2Configured
                  ? r2.enabled
                    ? `${r2.bucket || "Configured"} · ${r2.keep_days}d`
                    : `Paused · ${r2.bucket || "configured"}`
                  : "Not set up"}
              </span>
              <Button size="sm" variant="secondary" onClick={() => setR2Open(true)}>
                <CloudUpload size={14} className="text-fg-2" />
                {r2Configured ? "Edit" : "Set up"}
              </Button>
            </div>
          </div>
        </div>
      )}

      {r2 && (
        <R2Dialog
          key={r2Open ? "open" : "closed"}
          open={r2Open}
          initial={r2}
          onClose={() => setR2Open(false)}
          onSaved={() => {
            setR2Open(false);
            void qc.invalidateQueries({ queryKey: ["settings", "r2"] });
          }}
        />
      )}
    </Section>
  );
}

function R2Dialog({
  open,
  initial,
  onClose,
  onSaved,
}: {
  open: boolean;
  initial: R2Settings;
  onClose: () => void;
  onSaved: () => void;
}) {
  const [draft, setDraft] = useState<R2Settings>(() => initial);
  const [start] = useState<R2Settings>(() => ({ ...initial }));
  const [secret, setSecret] = useState("");
  const [attempted, setAttempted] = useState(false);
  const errors = r2Errors(draft);
  const dirty =
    secret.trim() !== "" ||
    draft.enabled !== start.enabled ||
    draft.account_id.trim() !== start.account_id.trim() ||
    draft.bucket.trim() !== start.bucket.trim() ||
    draft.access_key_id.trim() !== start.access_key_id.trim() ||
    (draft.prefix ?? "") !== (start.prefix ?? "") ||
    draft.keep_days !== start.keep_days;
  const { guard, dialog: discardDialog } = useDiscardGuard(dirty);

  const save = useMutation({
    mutationFn: () => api.settings.put("r2", r2Body(draft, secret)),
    onSuccess: () => {
      setSecret("");
      onSaved();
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
    <>
      <Dialog
        open={open}
        onClose={() => guard(onClose)}
        title="Cloudflare R2"
        subtitle="Off-site backup of the database. Only the database goes up; the master key never does."
        width={540}
        footer={
          <>
            <Button variant="ghost" onClick={() => guard(onClose)} disabled={save.isPending}>
              Cancel
            </Button>
            <Button
              variant="primary"
              type="submit"
              form="r2-backup-form"
              disabled={save.isPending}
              busy={save.isPending}
            >
              {save.isPending ? "Saving…" : "Save"}
            </Button>
          </>
        }
      >
        <form id="r2-backup-form" onSubmit={submit} noValidate className="flex flex-col gap-4">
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
            set={initial.secret_set}
            hint={initial.secret_hint}
            value={secret}
            onChange={(v) => {
              setSecret(v);
              save.reset();
            }}
          />
          {save.isError && (
            <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
              {errorText(save.error)}
            </p>
          )}
        </form>
      </Dialog>
      {discardDialog}
    </>
  );
}
