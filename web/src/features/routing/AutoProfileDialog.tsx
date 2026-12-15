import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Brain, ChevronDown, ChevronRight, Eye, Lock, Wrench } from "lucide-react";
import { type FormEvent, useEffect, useState } from "react";
import { type AutoProfile, api } from "../../lib/api";
import { formatContext, formatMs, kindLabel } from "../../lib/entities";
import { formatPercent } from "../../lib/observe";
import { autoProfilesQuery, modelsQuery, usageQuery } from "../../lib/queries";
import { useOnce } from "../../lib/useOnce";
import { useProviderProfiles } from "../../lib/useProviderProfile";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { Field, TextInput } from "../../ui/Fields";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { errorText } from "../../ui/States";
import { useDiscardGuard } from "../../ui/useDiscardGuard";
import {
  type AutoProfileForm,
  candidatePercent,
  canonicalAutoName,
  emptyAutoForm,
  formFromProfile,
  splitList,
  toAutoProfileBody,
  validateAutoForm,
  weightShares,
} from "./auto";

export function AutoProfileDialog({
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
  const [dirty, setDirty] = useState(false);
  const discard = useDiscardGuard(dirty);

  useEffect(() => {
    if (!open) setDirty(false);
  }, [open]);

  function finish() {
    setDirty(false);
    onClose();
  }

  function requestClose() {
    discard.guard(finish);
  }

  return (
    <>
      <Dialog
        open={open}
        onClose={requestClose}
        title={profile ? "Edit auto profile" : "New auto profile"}
        subtitle={`Clients call ${profile?.name ?? "auto/<name>"}; OneBridge ranks ready models every 60s.`}
        width={620}
        footerLeft={
          <span className="text-xs text-fg-3">Top 3 candidates become the live fallback chain</span>
        }
        footer={
          <>
            <Button
              variant="secondary"
              onClick={requestClose}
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
              className="h-10 rounded-[12px] px-5 text-sm"
            >
              {busy ? "Saving…" : "Save profile"}
            </Button>
          </>
        }
      >
        {open && (
          <ProfileForm
            profile={profile}
            existing={existing}
            onClose={finish}
            onBusy={setBusy}
            onDirtyChange={setDirty}
          />
        )}
      </Dialog>
      {discard.dialog}
    </>
  );
}

function ProfileForm({
  profile,
  existing,
  onClose,
  onBusy,
  onDirtyChange,
}: {
  profile: AutoProfile | null;
  existing: AutoProfile[];
  onClose: () => void;
  onBusy: (busy: boolean) => void;
  onDirtyChange?: (dirty: boolean) => void;
}) {
  const profileFor = useProviderProfiles();
  const qc = useQueryClient();
  const models = useQuery(modelsQuery);
  const usage = useQuery(usageQuery(30));
  const [form, setForm] = useState<AutoProfileForm>(() =>
    profile ? formFromProfile(profile) : emptyAutoForm(),
  );
  const [touched, setTouched] = useState(false);
  const [freshError, setFreshError] = useState<string | null>(null);
  const baseline = profile ? formFromProfile(profile) : emptyAutoForm();
  const dirty = (Object.keys(baseline) as (keyof AutoProfileForm)[]).some(
    (key) => form[key] !== baseline[key],
  );

  useEffect(() => {
    onDirtyChange?.(dirty);
  }, [dirty, onDirtyChange]);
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
  const send = useOnce(async () => {
    if (profile === null) {
      try {
        const latest = await qc.fetchQuery({ ...autoProfilesQuery, staleTime: 0 });
        const wanted = canonicalAutoName(form.name);
        if ((latest ?? []).some((p) => canonicalAutoName(p.name) === wanted)) {
          setFreshError("A profile with that name already exists.");
          return;
        }
      } catch (error) {
        setFreshError(`Couldn't check existing profiles. ${errorText(error)}`);
        return;
      }
    }
    await save.mutateAsync();
  });

  const baseCheck = validateAutoForm(
    form,
    existing.map((p) => p.name),
    profile?.name,
  );
  const check = freshError ? { ...baseCheck, name: freshError } : baseCheck;
  const errors = touched ? check : {};

  function submit(e: FormEvent) {
    e.preventDefault();
    setTouched(true);
    if (Object.keys(check).length > 0) return;
    void send();
  }

  const set = <K extends keyof AutoProfileForm>(key: K, value: AutoProfileForm[K]) => {
    if (key === "name") setFreshError(null);
    setForm((f) => ({ ...f, [key]: value }));
  };

  const wSucc = Math.max(0, Number(form.wSuccess) || 0);
  const wTtft = Math.max(0, Number(form.wTtft) || 0);
  const wBench = Math.max(0, Number(form.wBench) || 0);
  const shares = weightShares({ success: wSucc, ttft: wTtft, bench: wBench });
  const weightErr = errors.wSuccess ?? errors.wTtft ?? errors.wBench;

  const usageByModel = new Map((usage.data?.by_model ?? []).map((u) => [u.model, u]));
  const allowSet = new Set(splitList(form.allow));
  const denySet = new Set(splitList(form.deny));
  const minCtx = Math.max(0, Number(form.min_context) || 0);

  const formMatchesSaved =
    profile !== null &&
    profile.required.tools === form.tools &&
    profile.required.vision === form.vision &&
    profile.required.reasoning === form.reasoning &&
    String(profile.required.min_context) === form.min_context.trim() &&
    profile.allow_providers.join(", ") === form.allow &&
    profile.deny_providers.join(", ") === form.deny &&
    String(profile.weights.success) === form.wSuccess &&
    String(profile.weights.ttft) === form.wTtft &&
    String(profile.weights.bench) === form.wBench;

  const previewPicks =
    formMatchesSaved && profile && profile.candidates.length > 0
      ? profile.candidates.slice(0, 3).map((c) => {
          const prov = c.model.split("/")[0] ?? "gemini";
          const u = usageByModel.get(c.model);
          return {
            id: c.model,
            provider: prov,
            name: c.model.includes("/") ? c.model.slice(c.model.indexOf("/") + 1) : c.model,
            meta: [
              prov,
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
            if (m.gone) return false;
            if (allowSet.size > 0 && !allowSet.has(m.provider)) return false;
            if (denySet.has(m.provider)) return false;
            if (minCtx > 0 && (m.context ?? 0) < minCtx) return false;
            if (form.tools && m.caps?.tools !== "yes") return false;
            if (form.vision && m.caps?.vision !== "yes") return false;
            if (form.reasoning && m.caps?.reasoning !== "yes") return false;
            return true;
          })
          .map((m) => {
            const u = usageByModel.get(m.id);
            const succScore = u ? u.success_rate * 100 : 85;
            const ttftScore =
              u?.ttft_p50_ms != null ? Math.max(10, Math.min(100, 100 - u.ttft_p50_ms / 40)) : 75;
            const benchScore = 80;
            const totalW = wSucc + wTtft + wBench || 1;
            const score = Math.round((succScore * wSucc + ttftScore * wTtft + benchScore * wBench) / totalW);
            return {
              id: m.id,
              provider: m.provider,
              name: m.display || m.upstream_id,
              meta: [
                m.provider,
                u?.ttft_p50_ms != null ? formatMs(u.ttft_p50_ms) : formatContext(m.context),
                u ? formatPercent(u.success_rate) : null,
              ]
                .filter(Boolean)
                .join(" · "),
              score,
            };
          })
          .sort((a, b) => b.score - a.score)
          .slice(0, 3);

  return (
    <form id="auto-profile-form" onSubmit={submit} noValidate className="flex flex-col gap-4">
      <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-[1.75fr_1fr]">
        <Field label={profile ? "Profile name (immutable)" : "Profile name"} error={errors.name}>
          {(ids) => (
            <div className="relative">
              <TextInput
                {...ids}
                value={form.name}
                onChange={(e) => set("name", e.target.value)}
                placeholder="auto/coding"
                disabled={profile !== null}
                autoComplete="off"
                spellCheck={false}
                className={`font-mono num ${profile ? "pr-9 text-fg-2" : ""}`}
              />
              {profile && (
                <Lock
                  size={14}
                  aria-hidden
                  className="pointer-events-none absolute top-1/2 right-3 -translate-y-1/2 text-fg-4"
                />
              )}
            </div>
          )}
        </Field>
        <Field label="Min context window" error={errors.min_context}>
          {(ids) => (
            <TextInput
              {...ids}
              type="number"
              min={0}
              step={1}
              value={form.min_context}
              onChange={(e) => set("min_context", e.target.value)}
              className="font-mono font-semibold num"
            />
          )}
        </Field>
      </div>

      <fieldset className="flex flex-col gap-2">
        <legend className="mb-1 text-xs font-medium text-fg-2">Required capabilities</legend>
        <div className="flex flex-wrap gap-2.5">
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
                className={`inline-flex h-9 items-center gap-2 rounded-lg border px-3.5 text-[13px] transition-colors ${
                  active
                    ? "border-lime/50 bg-olive-tint font-semibold text-fg"
                    : "border-line-2 bg-panel-2 font-medium text-fg-3 hover:border-line-3 hover:text-fg-2"
                }`}
              >
                <Icon size={14} className={active ? "text-lime" : "text-fg-3"} />
                {label}
              </button>
            );
          })}
        </div>
      </fieldset>

      <div className="flex flex-col gap-2">
        <span className="text-xs font-medium text-fg-2">Ranking weights (normalized 0–100)</span>
        <div className="flex flex-col gap-3.5 rounded-xl border border-line-2 bg-panel-2 px-4 py-4">
          {[
            { label: "Success rate (24h)", raw: wSucc, pct: shares.success, key: "wSuccess" as const },
            { label: "Speed (TTFT p50)", raw: wTtft, pct: shares.ttft, key: "wTtft" as const },
            { label: "Bench score", raw: wBench, pct: shares.bench, key: "wBench" as const },
          ].map((w) => {
            const sliderVal = Math.min(200, Math.round(w.raw * 100));
            return (
              <div key={w.key} className="grid grid-cols-[136px_minmax(0,1fr)_34px] items-center gap-3.5">
                <span className="text-[13px] text-fg-2">{w.label}</span>
                <div className="relative flex items-center">
                  <div className="pointer-events-none h-1.5 w-full overflow-hidden rounded-full bg-line-2">
                    <div
                      className="h-full rounded-full bg-lime transition-[width] duration-150"
                      style={{ width: `${w.pct}%` }}
                    />
                  </div>
                  <input
                    type="range"
                    aria-label={w.label}
                    min={0}
                    max={200}
                    step={5}
                    value={sliderVal}
                    onChange={(e) => set(w.key, String(Number(e.target.value) / 100))}
                    className="absolute inset-0 h-5 w-full cursor-pointer opacity-0"
                  />
                </div>
                <span className="text-right text-[13px] font-semibold text-fg num">{w.pct}</span>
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

      <div className="flex flex-col gap-2">
        <div className="flex items-center justify-between gap-2">
          <span className="text-xs font-medium text-fg-2">Live top-3 fallback chain</span>
          <span className="text-[11.5px] text-fg-3">Ranks every 60s</span>
        </div>
        <div className="rounded-xl border border-line-2 bg-panel-2 px-4 py-1.5">
          {previewPicks.length === 0 ? (
            <p className="py-3 text-xs text-fg-3">No models match the current requirements yet.</p>
          ) : (
            <ol className="divide-y divide-line">
              {previewPicks.map((c, i) => (
                <li key={c.id} className="flex items-center gap-3 py-2.5">
                  <span className="w-3 shrink-0 text-[13px] font-semibold text-fg-3 num">{i + 1}</span>
                  <ProviderLogo
                    kind={c.provider}
                    name={kindLabel(c.provider)}
                    profile={profileFor(c.provider)}
                    size={28}
                  />
                  <div className="min-w-0 flex-1">
                    <p className="truncate text-[13.5px] font-semibold text-fg">{c.name}</p>
                    <p className="truncate text-xs text-fg-3 num">{c.meta}</p>
                  </div>
                  <span className="shrink-0 text-base font-bold text-lime num">{c.score}</span>
                </li>
              ))}
            </ol>
          )}
        </div>
      </div>

      <div className="flex flex-col gap-3">
        <button
          type="button"
          aria-expanded={showProviders}
          onClick={() => setShowProviders((v) => !v)}
          className="inline-flex w-fit items-center gap-1.5 text-[12.5px] font-medium text-fg-3 transition-colors hover:text-fg"
        >
          {showProviders ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
          Provider allow / deny filters
        </button>
        {showProviders && (
          <div className="grid grid-cols-1 gap-3 rounded-[14px] border border-line-2 bg-panel-2/60 p-3.5 sm:grid-cols-2">
            <Field label="Allow providers">
              {(ids) => (
                <TextInput
                  {...ids}
                  value={form.allow}
                  onChange={(e) => set("allow", e.target.value)}
                  placeholder="freepi, gemini"
                  autoComplete="off"
                  spellCheck={false}
                  className="font-mono num"
                />
              )}
            </Field>
            <Field label="Deny providers">
              {(ids) => (
                <TextInput
                  {...ids}
                  value={form.deny}
                  onChange={(e) => set("deny", e.target.value)}
                  placeholder="freepi"
                  autoComplete="off"
                  spellCheck={false}
                  className="font-mono num"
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
