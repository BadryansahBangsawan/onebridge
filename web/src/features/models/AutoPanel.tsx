import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { BrainCircuit, Pencil, Plus, Trash2 } from "lucide-react";
import { type FormEvent, useState } from "react";
import { type AutoProfile, api } from "../../lib/api";
import { formatContext } from "../../lib/entities";
import { autoProfilesQuery } from "../../lib/queries";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { Dialog } from "../../ui/Dialog";
import { Field, TextInput } from "../../ui/Fields";
import { Pill } from "../../ui/Pill";
import { Empty, ErrorState, errorText, Skeleton } from "../../ui/States";
import {
  type AutoProfileForm,
  emptyAutoForm,
  formFromProfile,
  toAutoProfileBody,
  validateAutoForm,
} from "./auto";

export function AutoPanel() {
  const profiles = useQuery(autoProfilesQuery);
  const qc = useQueryClient();
  const [editor, setEditor] = useState<AutoProfile | "new" | null>(null);
  const [deleting, setDeleting] = useState<AutoProfile | null>(null);

  const remove = useMutation({
    mutationFn: (name: string) => api.autoProfiles.remove(name),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["auto-profiles"] }),
  });

  const all = profiles.data ?? [];
  const editing = editor === "new" ? null : editor;

  return (
    <>
      <div className="mb-4 flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
        <p className="max-w-[62ch] text-[13px] leading-relaxed text-fg-2">
          An auto profile turns <span className="num text-fg-2">auto/name</span> into the three best models
          that meet its requirements. Scores come from 24-hour success and TTFT plus bench results.
        </p>
        <Button variant="primary" size="sm" onClick={() => setEditor("new")}>
          <Plus size={14} />
          New profile
        </Button>
      </div>

      {profiles.isPending && (
        <div className="grid gap-4 lg:grid-cols-2" role="status" aria-label="Loading auto profiles">
          {[0, 1, 2].map((i) => (
            <Skeleton key={i} className="h-56" />
          ))}
        </div>
      )}

      {profiles.isError && (
        <section className="panel">
          <ErrorState
            error={profiles.error}
            onRetry={() => profiles.refetch()}
            retrying={profiles.isFetching}
          />
        </section>
      )}

      {profiles.data && all.length === 0 && (
        <section className="panel">
          <Empty
            icon={<BrainCircuit size={20} />}
            title="No auto profiles"
            action={
              <Button variant="primary" size="sm" onClick={() => setEditor("new")}>
                New profile
              </Button>
            }
          >
            Create one to route <span className="num">auto/fast</span> to whichever models are doing best
            right now.
          </Empty>
        </section>
      )}

      {all.length > 0 && (
        <div className="grid gap-4 lg:grid-cols-2">
          {all.map((p) => (
            <article key={p.name} className="panel flex flex-col gap-3 p-4">
              <div className="flex items-start justify-between gap-3">
                <div className="min-w-0">
                  <p className="flex items-center gap-2">
                    <span className="truncate text-[15px] font-semibold num">{p.name}</span>
                    {p.seed && (
                      <Pill tone="neutral" dot={false}>
                        Seed
                      </Pill>
                    )}
                  </p>
                  <p className="mt-0.5 text-xs text-fg-3">
                    {requiredCaps(p).length > 0 ? requiredCaps(p).join(" · ") : "no required capability"} ·{" "}
                    {formatContext(p.required.min_context)} context
                  </p>
                </div>
                <div className="flex shrink-0 items-center gap-1">
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() => setEditor(p)}
                    aria-label={`Edit ${p.name}`}
                  >
                    <Pencil size={14} />
                    Edit
                  </Button>
                  {!p.seed && (
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => setDeleting(p)}
                      aria-label={`Delete ${p.name}`}
                    >
                      <Trash2 size={14} />
                    </Button>
                  )}
                </div>
              </div>

              <dl className="grid grid-cols-2 gap-x-3 gap-y-1 rounded-xl bg-panel-2 px-3 py-2 text-[11px]">
                <div className="col-span-2 flex min-w-0 justify-between gap-2">
                  <dt className="text-fg-3">Weights · success / TTFT / bench</dt>
                  <dd className="truncate font-medium num">
                    {p.weights.success} / {p.weights.ttft} / {p.weights.bench}
                  </dd>
                </div>
                {p.allow_providers.length > 0 && (
                  <div className="col-span-2 flex min-w-0 gap-2">
                    <dt className="shrink-0 text-fg-3">Only</dt>
                    <dd className="truncate text-fg-2">{p.allow_providers.join(", ")}</dd>
                  </div>
                )}
                {p.deny_providers.length > 0 && (
                  <div className="col-span-2 flex min-w-0 gap-2">
                    <dt className="shrink-0 text-fg-3">Never</dt>
                    <dd className="truncate text-fg-2">{p.deny_providers.join(", ")}</dd>
                  </div>
                )}
              </dl>

              <div className="flex flex-col gap-1.5">
                <p className="text-[11px] font-medium tracking-wide text-fg-3 uppercase">Top 3 now</p>
                {p.candidates.length === 0 ? (
                  <p className="text-xs text-fg-3">
                    No scored candidates yet. Bench runs and 24-hour stats fill this in.
                  </p>
                ) : (
                  <ol className="flex flex-col gap-1.5">
                    {p.candidates.slice(0, 3).map((c, i) => (
                      <li key={c.model} className="flex items-center gap-2 text-xs">
                        <span className="w-3 shrink-0 text-fg-3 num">{i + 1}</span>
                        <span className="min-w-0 flex-1 truncate num" title={c.model}>
                          {c.model}
                        </span>
                        <div className="h-1 w-16 shrink-0 overflow-hidden rounded-full bg-line-2">
                          <div
                            className="h-full rounded-full bg-lime"
                            style={{ width: `${Math.max(0, Math.min(100, c.score))}%` }}
                          />
                        </div>
                        <span className="w-10 shrink-0 text-right font-semibold num">
                          {c.score.toFixed(1)}
                        </span>
                      </li>
                    ))}
                  </ol>
                )}
              </div>
            </article>
          ))}
        </div>
      )}

      <ProfileDialog
        open={editor !== null}
        profile={editing}
        existing={all}
        onClose={() => setEditor(null)}
      />
      <ConfirmDialog
        open={deleting !== null}
        onClose={() => setDeleting(null)}
        title="Delete auto profile"
        confirmLabel="Delete profile"
        body={
          <>
            Delete <span className="font-semibold text-fg num">{deleting?.name}</span>? Requests to it start
            failing once it is gone.
          </>
        }
        onConfirm={() => (deleting ? remove.mutateAsync(deleting.name) : Promise.resolve())}
      />
    </>
  );
}

function requiredCaps(p: AutoProfile): string[] {
  const out: string[] = [];
  if (p.required.tools) out.push("tools");
  if (p.required.vision) out.push("vision");
  if (p.required.reasoning) out.push("reasoning");
  return out;
}

function ProfileDialog({
  open,
  profile,
  existing,
  onClose,
}: {
  open: boolean;
  profile: AutoProfile | null;
  existing: AutoProfile[];
  onClose: () => void;
}) {
  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={profile ? `Edit ${profile.name}` : "New auto profile"}
      width={580}
    >
      {open && <ProfileForm profile={profile} existing={existing} onClose={onClose} />}
    </Dialog>
  );
}

function ProfileForm({
  profile,
  existing,
  onClose,
}: {
  profile: AutoProfile | null;
  existing: AutoProfile[];
  onClose: () => void;
}) {
  const qc = useQueryClient();
  const [form, setForm] = useState<AutoProfileForm>(() =>
    profile ? formFromProfile(profile) : emptyAutoForm(),
  );
  const [touched, setTouched] = useState(false);

  const save = useMutation({
    mutationFn: () => api.autoProfiles.put(form.name.trim(), toAutoProfileBody(form)),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["auto-profiles"] });
      onClose();
    },
  });
  const send = useOnce(() => save.mutateAsync());

  const check = validateAutoForm(
    form,
    existing.map((p) => p.name),
    profile?.name,
  );
  const errors = touched ? check : {};

  function submit(e: FormEvent) {
    e.preventDefault();
    setTouched(true);
    if (Object.keys(check).length > 0) return;
    void send();
  }

  const set = <K extends keyof AutoProfileForm>(key: K, value: AutoProfileForm[K]) =>
    setForm((f) => ({ ...f, [key]: value }));

  return (
    <form onSubmit={submit} noValidate className="flex flex-col gap-4">
      <Field label="Name" error={errors.name} hint="Called as auto/name. Slashes are allowed.">
        {(ids) => (
          <TextInput
            {...ids}
            value={form.name}
            onChange={(e) => set("name", e.target.value)}
            placeholder="auto/fast"
            disabled={profile !== null}
            autoComplete="off"
            spellCheck={false}
            className="num"
          />
        )}
      </Field>

      <fieldset className="flex flex-col gap-2">
        <legend className="mb-1 text-[13px] font-medium">Required</legend>
        <div className="flex flex-wrap gap-2">
          {(["tools", "vision", "reasoning"] as const).map((key) => (
            <label
              key={key}
              className="inline-flex cursor-pointer items-center gap-2 rounded-xl border border-line px-3 py-2 text-[13px] hover:border-line-2 has-[:checked]:border-lime/40 has-[:checked]:bg-lime/[0.04]"
            >
              <input
                type="checkbox"
                checked={form[key]}
                onChange={(e) => set(key, e.target.checked)}
                className="size-4 accent-[#d4ff3a]"
              />
              {key}
            </label>
          ))}
        </div>
        <Field label="Minimum context" error={errors.min_context} hint="Tokens. 0 means no minimum.">
          {(ids) => (
            <TextInput
              {...ids}
              type="number"
              min={0}
              step={1}
              value={form.min_context}
              onChange={(e) => set("min_context", e.target.value)}
              className="num"
            />
          )}
        </Field>
      </fieldset>

      <div className="grid gap-3 sm:grid-cols-2">
        <Field label="Allow providers" hint="Comma separated. Empty allows all.">
          {(ids) => (
            <TextInput
              {...ids}
              value={form.allow}
              onChange={(e) => set("allow", e.target.value)}
              placeholder="freepi, gemini"
              autoComplete="off"
              spellCheck={false}
              className="num"
            />
          )}
        </Field>
        <Field label="Deny providers" hint="Comma separated. Wins over allow.">
          {(ids) => (
            <TextInput
              {...ids}
              value={form.deny}
              onChange={(e) => set("deny", e.target.value)}
              placeholder="freecode"
              autoComplete="off"
              spellCheck={false}
              className="num"
            />
          )}
        </Field>
      </div>

      <fieldset className="flex flex-col gap-2">
        <legend className="mb-1 text-[13px] font-medium">Weights</legend>
        <div className="grid gap-3 sm:grid-cols-3">
          <Field label="Success" error={errors.wSuccess}>
            {(ids) => (
              <TextInput
                {...ids}
                type="number"
                min={0}
                step={0.1}
                value={form.wSuccess}
                onChange={(e) => set("wSuccess", e.target.value)}
                className="num"
              />
            )}
          </Field>
          <Field label="TTFT" error={errors.wTtft}>
            {(ids) => (
              <TextInput
                {...ids}
                type="number"
                min={0}
                step={0.1}
                value={form.wTtft}
                onChange={(e) => set("wTtft", e.target.value)}
                className="num"
              />
            )}
          </Field>
          <Field label="Bench" error={errors.wBench}>
            {(ids) => (
              <TextInput
                {...ids}
                type="number"
                min={0}
                step={0.1}
                value={form.wBench}
                onChange={(e) => set("wBench", e.target.value)}
                className="num"
              />
            )}
          </Field>
        </div>
      </fieldset>

      {save.isError && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
          {errorText(save.error)}
        </p>
      )}

      <div className="mt-1 flex justify-end gap-2">
        <Button variant="ghost" onClick={onClose}>
          Cancel
        </Button>
        <Button variant="primary" type="submit" disabled={save.isPending} busy={save.isPending}>
          {save.isPending ? "Saving…" : "Save profile"}
        </Button>
      </div>
    </form>
  );
}
