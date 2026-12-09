import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Minus, Play, Plus } from "lucide-react";
import { useEffect, useState } from "react";
import { api, type BenchRun } from "../../lib/api";
import { kindLabel } from "../../lib/entities";
import { formatAgo } from "../../lib/format";
import { benchQuery, modelsQuery, providersQuery, settingQuery } from "../../lib/queries";
import { useProviderProfiles } from "../../lib/useProviderProfile";
import { Button } from "../../ui/Button";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { errorText, Skeleton } from "../../ui/States";
import { Toggle } from "../../ui/Toggle";
import { type BenchBudgetForm, benchForm, mergeBenchProviders } from "../models/bench";
import { RunBenchDialog } from "../models/RunBenchDialog";
import type { BenchSettingsV2 } from "./api";
import { LoadError, Section } from "./Section";

function summarizeLastRun(runs: BenchRun[]): string {
  if (runs.length === 0) return "No benchmark runs yet";
  const latestMs = runs.reduce((max, r) => Math.max(max, r.started_ms), 0);
  const windowStart = latestMs - 30 * 60_000;
  const recent = runs.filter((r) => r.started_ms >= windowStart);
  const count = recent.length || runs.length;
  return `${formatAgo(latestMs)} · ${count} ${count === 1 ? "model" : "models"} scored`;
}

export function BenchSettingsSection({ onRunNow }: { onRunNow?: () => void } = {}) {
  const qc = useQueryClient();
  const settings = useQuery(settingQuery("bench"));
  const providers = useQuery(providersQuery);
  const models = useQuery(modelsQuery);
  const runs = useQuery(benchQuery());
  const [runOpen, setRunOpen] = useState(false);
  const [queued, setQueued] = useState<number | null>(null);

  const providerList = providers.data ?? [];
  const providerIds = providerList.map((p) => p.id);
  const providerMeta = new Map(providerList.map((p) => [p.id, p]));

  const providerName = (id: string) => {
    const found = providerMeta.get(id);
    return found?.display || kindLabel(found?.kind ?? id);
  };
  const providerKind = (id: string) => providerMeta.get(id)?.kind ?? id;

  return (
    <div className="flex flex-col gap-4">
      {queued !== null && (
        <p role="status" className="rounded-xl bg-ok/10 px-3.5 py-2.5 text-[13px] text-ok">
          Queued {queued} {queued === 1 ? "benchmark run" : "benchmark runs"}. Results appear on Models.
        </p>
      )}

      {settings.isPending ? (
        <Skeleton className="h-48" />
      ) : settings.isError ? (
        <Section
          id="bench-settings"
          title="Nightly benchmark"
          description="Scores new models so Routing › Auto can pick the best one. Results are on the Models page."
        >
          <LoadError
            error={settings.error}
            onRetry={() => settings.refetch()}
            retrying={settings.isFetching}
          />
        </Section>
      ) : (
        <BenchEditor
          initial={settings.data as BenchSettingsV2}
          providers={providerIds}
          labelFor={providerName}
          kindFor={providerKind}
          runs={runs.data ?? []}
          onRunNow={onRunNow ?? (() => setRunOpen(true))}
          showHeaderRunButton={!onRunNow}
          onSaved={(next) => qc.setQueryData(["settings", "bench"], next)}
        />
      )}

      {!onRunNow && (
        <RunBenchDialog
          open={runOpen}
          onClose={() => setRunOpen(false)}
          models={models.data ?? []}
          providers={providerList}
          onQueued={(n) => setQueued(n)}
        />
      )}
    </div>
  );
}

function BenchEditor({
  initial,
  providers,
  labelFor,
  kindFor,
  runs,
  onRunNow,
  showHeaderRunButton,
  onSaved,
}: {
  initial: BenchSettingsV2;
  providers: string[];
  labelFor: (id: string) => string;
  kindFor: (id: string) => string;
  runs: BenchRun[];
  onRunNow: () => void;
  showHeaderRunButton: boolean;
  onSaved: (next: BenchSettingsV2) => void;
}) {
  const [enabled, setEnabled] = useState(initial.enabled ?? true);
  const [form, setForm] = useState<BenchBudgetForm>(() => benchForm(initial, providers));
  const profileFor = useProviderProfiles();
  const [timeError, setTimeError] = useState<string | null>(null);
  const [lastAttempt, setLastAttempt] = useState<BenchSettingsV2 | null>(null);
  const [saved, setSaved] = useState(false);

  useEffect(() => {
    setForm((prev) => mergeBenchProviders(prev, initial, providers));
  }, [providers, initial]);

  const save = useMutation({
    mutationFn: (value: BenchSettingsV2) => api.settings.put("bench", value),
    onMutate: (value) => {
      setSaved(false);
      setLastAttempt(value);
    },
    onSuccess: (res, vars) => {
      setSaved(true);
      onSaved((res as BenchSettingsV2 | undefined) ?? vars);
    },
  });

  function buildPayload(
    nextEnabled: boolean,
    nextHour: string,
    nextBudgets: Record<string, string>,
  ): BenchSettingsV2 | null {
    if (!/^([01]\d|2[0-3]):[0-5]\d$/.test(nextHour)) {
      setTimeError("Pick a start time between 00:00 and 23:59.");
      return null;
    }
    setTimeError(null);
    const nightly_budget: Record<string, number> = {};
    for (const [id, raw] of Object.entries(nextBudgets)) {
      const n = Number(raw);
      nightly_budget[id] = Number.isFinite(n) && n >= 0 ? Math.floor(n) : 0;
    }
    return { enabled: nextEnabled, hour: nextHour, nightly_budget };
  }

  function persist(nextEnabled: boolean, nextHour: string, nextBudgets: Record<string, string>) {
    const payload = buildPayload(nextEnabled, nextHour, nextBudgets);
    if (payload) save.mutate(payload);
  }

  function stepBudget(id: string, delta: number) {
    const current = Number(form.budgets[id] ?? 0);
    const nextVal = Math.max(0, (Number.isFinite(current) ? Math.floor(current) : 0) + delta);
    const nextBudgets = { ...form.budgets, [id]: String(nextVal) };
    setForm((f) => ({ ...f, budgets: nextBudgets }));
    persist(enabled, form.hour, nextBudgets);
  }

  const budgetIds = Object.keys(form.budgets);

  return (
    <div className="grid grid-cols-1 items-start gap-4 xl:grid-cols-[minmax(0,1fr)_520px]">
      <Section
        id="bench-settings"
        title="Nightly benchmark"
        description="Scores new models so Routing › Auto can pick the best one. Results are on the Models page."
        headerAction={
          showHeaderRunButton ? (
            <Button size="sm" variant="secondary" onClick={onRunNow}>
              <Play size={14} />
              Run now
            </Button>
          ) : undefined
        }
      >
        <div className="-mx-5 -mb-5 divide-y divide-line border-t border-line sm:-mx-[22px] sm:-mb-[22px]">
          <div className="flex items-center justify-between gap-4 px-5 py-3.5 sm:px-[22px]">
            <p className="text-[13.5px] font-medium text-fg">Run every night</p>
            <Toggle
              checked={enabled}
              onChange={(next) => {
                setEnabled(next);
                persist(next, form.hour, form.budgets);
              }}
              label="Run every night"
            />
          </div>

          <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-3.5 sm:px-[22px]">
            <div className="min-w-0 flex-1">
              <label htmlFor="bench-start-time" className="text-[13.5px] font-medium text-fg">
                Start at
              </label>
              <p className="mt-0.5 text-xs text-fg-3">Time on this host.</p>
            </div>
            <input
              id="bench-start-time"
              type="time"
              value={form.hour}
              onChange={(e) => {
                const nextHour = e.target.value;
                setForm((f) => ({ ...f, hour: nextHour }));
                persist(enabled, nextHour, form.budgets);
              }}
              className="h-9 rounded-[10px] border border-line-3 bg-well px-3 font-mono text-[13px] text-fg focus:border-lime focus:outline-none"
            />
          </div>

          <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-3.5 sm:px-[22px]">
            <div className="min-w-0 flex-1">
              <p className="text-[13.5px] font-medium text-fg">Last run</p>
              <p className="mt-0.5 text-xs text-fg-3">{summarizeLastRun(runs)}</p>
            </div>
            <Link to="/models" className="text-xs font-medium text-lime hover:underline">
              See results →
            </Link>
          </div>

          {(timeError || save.isPending || saved || save.isError) && (
            <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-2.5 text-xs sm:px-[22px]">
              {timeError ? (
                <span role="alert" className="text-bad">
                  {timeError}
                </span>
              ) : save.isPending ? (
                <span role="status" className="text-fg-3">
                  Saving…
                </span>
              ) : save.isError ? (
                <>
                  <span role="alert" className="text-bad">
                    Couldn&apos;t save. {errorText(save.error)}
                  </span>
                  {lastAttempt && (
                    <Button size="sm" onClick={() => save.mutate(lastAttempt)}>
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
        </div>
      </Section>

      <Section
        id="bench-budgets"
        title="Requests per provider"
        description="How many requests each provider may spend per night. 0 skips it."
      >
        {budgetIds.length === 0 ? (
          <p className="text-[13px] text-fg-3">Add a provider first; its nightly budget appears here.</p>
        ) : (
          <ul className="-mx-5 -mb-5 divide-y divide-line border-t border-line sm:-mx-[22px] sm:-mb-[22px]">
            {budgetIds.map((id) => {
              const name = labelFor(id);
              const val = Number(form.budgets[id] ?? 0);
              return (
                <li
                  key={id}
                  className="flex flex-wrap items-center justify-between gap-3 px-5 py-3.5 sm:px-[22px]"
                >
                  <div className="flex min-w-0 flex-1 items-center gap-3">
                    <ProviderLogo kind={kindFor(id)} name={name} profile={profileFor(id)} size={30} />
                    <span className="truncate text-[13.5px] font-medium text-fg">{name}</span>
                  </div>
                  <div className="inline-flex h-[34px] items-center rounded-[10px] border border-line-3 bg-well">
                    <button
                      type="button"
                      aria-label={`Decrease ${name} budget`}
                      disabled={!Number.isFinite(val) || val <= 0}
                      onClick={() => stepBudget(id, -1)}
                      className="grid h-full w-8 place-items-center text-fg-3 transition-colors hover:text-fg disabled:opacity-35"
                    >
                      <Minus size={13} />
                    </button>
                    <input
                      aria-label={`${name} budget`}
                      type="number"
                      min={0}
                      step={1}
                      value={form.budgets[id] ?? "0"}
                      onChange={(e) => {
                        const nextBudgets = { ...form.budgets, [id]: e.target.value };
                        setForm((f) => ({ ...f, budgets: nextBudgets }));
                        if (/^\d+$/.test(e.target.value.trim())) {
                          persist(enabled, form.hour, nextBudgets);
                        }
                      }}
                      className="h-full w-11 bg-transparent text-center font-mono text-[13px] text-fg num focus:outline-none [appearance:textfield] [&::-webkit-inner-spin-button]:appearance-none [&::-webkit-outer-spin-button]:appearance-none"
                    />
                    <button
                      type="button"
                      aria-label={`Increase ${name} budget`}
                      onClick={() => stepBudget(id, 1)}
                      className="grid h-full w-8 place-items-center text-fg-3 transition-colors hover:text-fg"
                    >
                      <Plus size={13} />
                    </button>
                  </div>
                </li>
              );
            })}
          </ul>
        )}
      </Section>
    </div>
  );
}
