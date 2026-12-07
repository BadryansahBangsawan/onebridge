import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Brain,
  BrainCircuit,
  ChevronDown,
  ChevronRight,
  Eye,
  Pencil,
  Plus,
  Trash2,
  Wrench,
} from "lucide-react";
import { type FormEvent, useState } from "react";
import { type AutoProfile, api } from "../../lib/api";
import { formatContext, formatMs, kindLabel } from "../../lib/entities";
import { formatPercent } from "../../lib/observe";
import { autoProfilesQuery, modelsQuery, usageQuery } from "../../lib/queries";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { Dialog } from "../../ui/Dialog";
import { Field, TextInput } from "../../ui/Fields";
import { Pill } from "../../ui/Pill";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { Empty, ErrorState, errorText, Skeleton } from "../../ui/States";
import {
  type AutoProfileForm,
  candidatePercent,
  emptyAutoForm,
  formFromProfile,
  splitList,
  toAutoProfileBody,
  validateAutoForm,
  weightShares,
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
                    {p.required.min_context > 0
                      ? `${formatContext(p.required.min_context)} context`
                      : "any context"}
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
                    {(() => {
                      const shares = weightShares(p.weights);
                      return `${shares.success}% / ${shares.ttft}% / ${shares.bench}%`;
                    })()}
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
                    {p.candidates.slice(0, 3).map((c, i) => {
                      const pct = candidatePercent(c.score, p.weights);
                      return (
                        <li key={c.model} className="flex items-center gap-2 text-xs">
                          <span className="w-3 shrink-0 text-fg-3 num">{i + 1}</span>
                          <span className="min-w-0 flex-1 truncate num" title={c.model}>
                            {c.model}
                          </span>
                          <div className="h-1 w-16 shrink-0 overflow-hidden rounded-full bg-line-2">
                            <div className="h-full rounded-full bg-lime" style={{ width: `${pct}%` }} />
                          </div>
                          <span className="w-10 shrink-0 text-right font-semibold num">
                            {Math.round(pct)}
                          </span>
                        </li>
                      );
                    })}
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
  const [busy, setBusy] = useState(false);
  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={profile ? "Edit auto profile" : "New auto profile"}
      subtitle={`Clients call ${profile?.name ?? "auto/<name>"}; OneBridge picks the model.`}
      width={600}
      footerLeft={<span className="text-xs text-fg-3">Top 3 become the fallback chain</span>}
      footer={
        <>
          <Button
            variant="secondary"
            onClick={onClose}
            className="h-10 rounded-[12px] bg-panel-2 px-4 text-sm"
          >
            Cancel
          </Button>
          <Button
            variant="primary"
            type="submit"
            form="auto-profile-form"
            disabled={busy}
            busy={busy}
            className="h-10 rounded-[12px] px-4 text-sm"
          >
            {busy ? "Saving…" : "Save profile"}
          </Button>
        </>
      }
    >
      {open && <ProfileForm profile={profile} existing={existing} onClose={onClose} onBusy={setBusy} />}
    </Dialog>
  );
}

function ProfileForm({
  profile,
  existing,
  onClose,
  onBusy,
}: {
  profile: AutoProfile | null;
  existing: AutoProfile[];
  onClose: () => void;
  onBusy: (busy: boolean) => void;
}) {
  const qc = useQueryClient();
  const models = useQuery(modelsQuery);
  const usage = useQuery(usageQuery(30));
  const [form, setForm] = useState<AutoProfileForm>(() =>
    profile ? formFromProfile(profile) : emptyAutoForm(),
  );
  const [touched, setTouched] = useState(false);
  const [showProviders, setShowProviders] = useState(() =>
    Boolean(profile?.allow_providers.length || profile?.deny_providers.length),
  );

  const save = useMutation({
    mutationFn: () => {
      onBusy(true);
      return api.autoProfiles.put(form.name.trim(), toAutoProfileBody(form));
    },
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["auto-profiles"] });
      onClose();
    },
    onSettled: () => onBusy(false),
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

  const wSucc = Math.max(0, Number(form.wSuccess) || 0);
  const wTtft = Math.max(0, Number(form.wTtft) || 0);
  const wBench = Math.max(0, Number(form.wBench) || 0);
  const shares = weightShares({ success: wSucc, ttft: wTtft, bench: wBench });
  const weightErr = errors.wSuccess ?? errors.wTtft ?? errors.wBench;

  const usageByModel = new Map((usage.data?.by_model ?? []).map((u) => [u.model, u]));
  const allowSet = new Set(splitList(form.allow));
  const denySet = new Set(splitList(form.deny));
  const minCtx = Math.max(0, Number(form.min_context) || 0);

  const previewPicks =
    profile && profile.candidates.length > 0
      ? profile.candidates.slice(0, 3).map((c) => {
          const prov = c.model.split("/")[0] ?? "gemini";
          const u = usageByModel.get(c.model);
          return {
            id: c.model,
            provider: prov,
            name: c.model.includes("/") ? c.model.slice(c.model.indexOf("/") + 1) : c.model,
            meta: [
              kindLabel(prov),
              u?.ttft_p50_ms != null ? formatMs(u.ttft_p50_ms) : null,
              u ? formatPercent(u.success_rate) : null,
            ]
              .filter(Boolean)
              .join(" · "),
            score: Math.round(candidatePercent(c.score, profile.weights)),
          };
        })
      : (models.data ?? [])
          .filter((m) => {
            if (allowSet.size > 0 && !allowSet.has(m.provider)) return false;
            if (denySet.has(m.provider)) return false;
            if (minCtx > 0 && (m.context ?? 0) < minCtx) return false;
            if (form.tools && m.caps?.tools !== "yes") return false;
            if (form.vision && m.caps?.vision !== "yes") return false;
            if (form.reasoning && m.caps?.reasoning !== "yes") return false;
            return true;
          })
          .slice(0, 3)
          .map((m, i) => {
            const u = usageByModel.get(m.id);
            const score = u ? Math.round(u.success_rate * 100) : Math.max(70, 92 - i * 4);
            return {
              id: m.id,
              provider: m.provider,
              name: m.display || m.upstream_id,
              meta: [
                kindLabel(m.provider),
                u?.ttft_p50_ms != null ? formatMs(u.ttft_p50_ms) : formatContext(m.context),
                u ? formatPercent(u.success_rate) : null,
              ]
                .filter(Boolean)
                .join(" · "),
              score,
            };
          });

  return (
    <form id="auto-profile-form" onSubmit={submit} noValidate className="flex flex-col gap-[18px]">
      <div className="grid gap-3 sm:grid-cols-2">
        <Field label="Name" error={errors.name}>
          {(ids) => (
            <TextInput
              {...ids}
              value={form.name}
              onChange={(e) => set("name", e.target.value)}
              placeholder="auto/coding"
              disabled={profile !== null}
              autoComplete="off"
              spellCheck={false}
              className="num"
            />
          )}
        </Field>
        <Field label="Min context" error={errors.min_context}>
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
      </div>

      <fieldset className="flex flex-col gap-[7px]">
        <legend className="mb-1 text-[13px] font-medium text-fg-2">Must support</legend>
        <div className="flex flex-wrap gap-2">
          {(
            [
              ["tools", "Tools", Wrench],
              ["reasoning", "Reasoning", Brain],
              ["vision", "Vision", Eye],
            ] as const
          ).map(([key, label, Icon]) => {
            const active = form[key];
            return (
              <button
                key={key}
                type="button"
                aria-pressed={active}
                onClick={() => set(key, !active)}
                className={`inline-flex h-[30px] items-center gap-1.5 rounded-[10px] border px-[11px] text-[13px] font-medium transition-colors ${
                  active
                    ? "border-lime/25 bg-olive-tint text-fg"
                    : "border-line-2 bg-panel-2 text-fg-2 hover:border-line-3"
                }`}
              >
                <Icon size={13} className={active ? "text-lime" : "text-fg-3"} />
                {label}
              </button>
            );
          })}
        </div>
      </fieldset>

      <div className="flex flex-col gap-[7px]">
        <span className="text-[13px] font-medium text-fg-2">Rank by</span>
        <div className="flex flex-col gap-2.5 rounded-[14px] border border-line-2 bg-panel-2 p-3.5">
          {[
            { label: "Success rate", raw: wSucc, pct: shares.success, key: "wSuccess" as const },
            { label: "Speed (TTFT)", raw: wTtft, pct: shares.ttft, key: "wTtft" as const },
            { label: "Bench score", raw: wBench, pct: shares.bench, key: "wBench" as const },
          ].map((w) => {
            const sliderVal = Math.min(200, Math.round(w.raw * 100));
            return (
              <div key={w.key} className="grid grid-cols-[112px_minmax(0,1fr)_42px] items-center gap-3">
                <span className="text-[13px] text-fg-2">{w.label}</span>
                <input
                  type="range"
                  aria-label={w.label}
                  min={0}
                  max={200}
                  step={5}
                  value={sliderVal}
                  onChange={(e) => set(w.key, String(Number(e.target.value) / 100))}
                  className="h-1.5 w-full cursor-pointer accent-[var(--color-lime)]"
                />
                <span className="text-right text-[13px] font-semibold text-fg num">{w.pct}%</span>
              </div>
            );
          })}
        </div>
        {weightErr && (
          <p role="alert" className="text-xs text-bad">
            {weightErr}
          </p>
        )}
      </div>

      <div className="flex flex-col gap-[7px]">
        <span className="text-[13px] font-medium text-fg-2">Right now it picks</span>
        <div className="rounded-[14px] border border-line-2 bg-panel-2 px-3.5 py-1.5">
          {previewPicks.length === 0 ? (
            <p className="py-3 text-xs text-fg-3">No models match the current requirements yet.</p>
          ) : (
            <ol className="divide-y divide-line">
              {previewPicks.map((c, i) => (
                <li key={c.id} className="flex items-center gap-3 py-2">
                  <span className="w-3 shrink-0 text-[13px] font-semibold text-fg-3 num">{i + 1}</span>
                  <ProviderLogo kind={c.provider} name={kindLabel(c.provider)} size={28} />
                  <div className="min-w-0 flex-1">
                    <p className="truncate text-sm font-medium text-fg">{c.name}</p>
                    <p className="truncate text-xs text-fg-3 num">{c.meta}</p>
                  </div>
                  <span className="shrink-0 text-[15px] font-semibold text-lime num">{c.score}</span>
                </li>
              ))}
            </ol>
          )}
        </div>
      </div>

      <div className="flex flex-col gap-3">
        <button
          type="button"
          onClick={() => setShowProviders((v) => !v)}
          className="inline-flex w-fit items-center gap-1.5 text-[13px] font-medium text-fg-2 transition-colors hover:text-fg"
        >
          {showProviders ? (
            <ChevronDown size={14} className="text-fg-3" />
          ) : (
            <ChevronRight size={14} className="text-fg-3" />
          )}
          Provider allow / deny filters
        </button>
        {showProviders && (
          <div className="grid gap-3 rounded-[14px] border border-line-2 bg-panel-2/60 p-3.5 sm:grid-cols-2">
            <Field label="Allow providers">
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
            <Field label="Deny providers">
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
        )}
      </div>

      {save.isError && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
          {errorText(save.error)}
        </p>
      )}
    </form>
  );
}
