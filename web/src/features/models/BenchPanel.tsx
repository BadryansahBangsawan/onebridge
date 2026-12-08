import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { FlaskConical, Play, Search } from "lucide-react";
import { type FormEvent, useEffect, useState } from "react";
import { api, type BenchSettings, type Model, type Provider } from "../../lib/api";
import { formatMs, kindLabel } from "../../lib/entities";
import { formatDateTime } from "../../lib/format";
import { benchQuery, modelsQuery, providersQuery, settingQuery } from "../../lib/queries";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { Field, Select } from "../../ui/Fields";
import { Pill } from "../../ui/Pill";
import { Empty, ErrorState, errorText, Skeleton } from "../../ui/States";
import { type BenchBudgetForm, benchForm, mergeBenchProviders, parseBenchForm, scoreTone } from "./bench";

const PAGE_SIZE = 25;

export function BenchPanel() {
  const qc = useQueryClient();
  const runs = useQuery(benchQuery());
  const providers = useQuery(providersQuery);
  const models = useQuery(modelsQuery);
  const settings = useQuery(settingQuery("bench"));
  const [search, setSearch] = useState("");
  const [page, setPage] = useState(1);
  const [running, setRunning] = useState(false);
  const [queued, setQueued] = useState<number | null>(null);

  const all = runs.data ?? [];
  const q = search.trim().toLowerCase();
  const filtered = q
    ? all.filter((r) => r.model.toLowerCase().includes(q) || r.provider.toLowerCase().includes(q))
    : all;
  const pages = Math.max(1, Math.ceil(filtered.length / PAGE_SIZE));
  const current = Math.min(page, pages);
  const rows = filtered.slice((current - 1) * PAGE_SIZE, current * PAGE_SIZE);
  const providerIds = (providers.data ?? []).map((p) => p.id);
  const providerName = (id: string) => {
    const found = (providers.data ?? []).find((p) => p.id === id);
    return found?.display || kindLabel(found?.kind ?? id);
  };

  return (
    <div className="flex flex-col gap-5">
      <section className="panel" aria-labelledby="bench-budget-title">
        <div className="px-[22px] pt-5 pb-3">
          <h2 id="bench-budget-title" className="text-[15px] font-semibold">
            Nightly bench
          </h2>
          <p className="mt-1 text-[13px] leading-relaxed text-fg-2">
            Small scored suite for models that are new or older than seven days. Requests per provider each
            night; 0 skips a provider.
          </p>
        </div>
        {settings.isPending && (
          <div className="px-[22px] pb-5" role="status" aria-label="Loading bench budget">
            <Skeleton className="h-24" />
          </div>
        )}
        {settings.isError && (
          <ErrorState
            error={settings.error}
            onRetry={() => settings.refetch()}
            retrying={settings.isFetching}
          />
        )}
        {settings.data && (
          <BudgetForm
            settings={settings.data}
            providers={providerIds}
            labelFor={providerName}
            onSaved={() => qc.invalidateQueries({ queryKey: ["settings", "bench"] })}
          />
        )}
      </section>

      <section className="panel" aria-labelledby="bench-runs-title">
        <div className="flex flex-col gap-3 px-[22px] pt-5 pb-3 sm:flex-row sm:items-center sm:justify-between">
          <div>
            <h2 id="bench-runs-title" className="text-[15px] font-semibold">
              Runs
            </h2>
            <p className="mt-0.5 text-xs text-fg-3">
              {runs.data ? `${all.length} ${all.length === 1 ? "run" : "runs"} kept` : "Loading runs…"}
            </p>
          </div>
          <Button
            variant="primary"
            size="sm"
            onClick={() => setRunning(true)}
            disabled={models.isPending || providers.isPending}
          >
            <Play size={14} />
            Run now
          </Button>
        </div>

        {queued !== null && (
          <p role="status" className="mx-[22px] mb-3 rounded-xl bg-ok/10 px-3 py-2 text-[13px] text-ok">
            Queued {queued} {queued === 1 ? "run" : "runs"}. Results appear here as they finish.
          </p>
        )}

        {all.length > 0 && (
          <div className="px-[22px] pb-3">
            <label className="relative flex max-w-[340px] items-center">
              <Search size={15} className="pointer-events-none absolute left-3 text-fg-3" />
              <span className="sr-only">Search bench runs</span>
              <input
                type="search"
                value={search}
                onChange={(e) => {
                  setSearch(e.target.value);
                  setPage(1);
                }}
                placeholder="Search model or provider"
                className="h-[38px] w-full rounded-xl border border-line bg-panel pr-3 pl-9 text-[13px] placeholder:text-fg-3 focus:border-lime/50 focus:outline-none"
              />
            </label>
          </div>
        )}

        {runs.isPending && (
          <div className="flex flex-col gap-2 px-[22px] pb-5" role="status" aria-label="Loading bench runs">
            <Skeleton className="h-10" />
            <Skeleton className="h-10" />
            <Skeleton className="h-10" />
          </div>
        )}

        {runs.isError && (
          <ErrorState error={runs.error} onRetry={() => runs.refetch()} retrying={runs.isFetching} />
        )}

        {runs.data && all.length === 0 && (
          <Empty
            icon={<FlaskConical size={20} />}
            title="No bench runs yet"
            action={
              <Button variant="primary" size="sm" onClick={() => setRunning(true)}>
                Run now
              </Button>
            }
          >
            The nightly job tests new models here. You can also run one now without waiting for the schedule.
          </Empty>
        )}

        {filtered.length === 0 && all.length > 0 && (
          <Empty
            icon={<Search size={20} />}
            title="No runs match"
            action={
              <Button size="sm" onClick={() => setSearch("")}>
                Clear search
              </Button>
            }
          >
            Try another model id or provider.
          </Empty>
        )}

        {rows.length > 0 && (
          <div className="overflow-x-auto">
            <table className="w-full min-w-[960px] text-left text-[13px]">
              <thead>
                <tr className="border-y border-line text-xs text-fg-3">
                  <th className="px-5 py-2.5 font-medium">Model</th>
                  <th className="px-3 py-2.5 font-medium">Provider</th>
                  <th className="px-3 py-2.5 font-medium">Started</th>
                  <th className="px-3 py-2.5 text-right font-medium">Score</th>
                  <th className="px-3 py-2.5 text-right font-medium">Tools</th>
                  <th className="px-3 py-2.5 text-right font-medium">JSON</th>
                  <th className="px-3 py-2.5 text-right font-medium">Code</th>
                  <th className="px-3 py-2.5 text-right font-medium">Math</th>
                  <th className="px-3 py-2.5 text-right font-medium">Format</th>
                  <th className="px-3 py-2.5 text-right font-medium">TTFT</th>
                  <th className="px-3 py-2.5 text-right font-medium">tok/s</th>
                  <th className="px-5 py-2.5 text-right font-medium">Tokens</th>
                </tr>
              </thead>
              <tbody>
                {rows.map((r) => (
                  <tr key={r.id} className="border-b border-line/70 last:border-b-0 hover:bg-panel-2/60">
                    <td className="max-w-[260px] truncate px-5 py-2.5 font-medium num" title={r.model}>
                      {r.model}
                    </td>
                    <td className="px-3 py-2.5 text-fg-2">{providerName(r.provider)}</td>
                    <td className="px-3 py-2.5 text-xs whitespace-nowrap text-fg-3">
                      {formatDateTime(r.started_ms)}
                    </td>
                    <td className="px-3 py-2.5 text-right">
                      <Pill tone={scoreTone(r.score_total)} dot={false}>
                        {r.score_total.toFixed(1)}
                      </Pill>
                    </td>
                    <td className="px-3 py-2.5 text-right text-fg-2 num">{scoreCell(r.scores?.tools)}</td>
                    <td className="px-3 py-2.5 text-right text-fg-2 num">{scoreCell(r.scores?.json)}</td>
                    <td className="px-3 py-2.5 text-right text-fg-2 num">{scoreCell(r.scores?.code)}</td>
                    <td className="px-3 py-2.5 text-right text-fg-2 num">{scoreCell(r.scores?.math)}</td>
                    <td className="px-3 py-2.5 text-right text-fg-2 num">{scoreCell(r.scores?.format)}</td>
                    <td className="px-3 py-2.5 text-right text-fg-2 num">
                      {r.ttft_ms != null ? formatMs(r.ttft_ms) : "—"}
                    </td>
                    <td className="px-3 py-2.5 text-right text-fg-2 num">
                      {Number.isFinite(r.tokens_per_s) ? r.tokens_per_s.toFixed(1) : "—"}
                    </td>
                    <td className="px-5 py-2.5 text-right text-fg-2 num">{r.tokens_used}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}

        {pages > 1 && (
          <nav className="flex items-center justify-between gap-3 px-[22px] py-4" aria-label="Bench pages">
            <p className="text-xs text-fg-3 num">
              {(current - 1) * PAGE_SIZE + 1}–{Math.min(current * PAGE_SIZE, filtered.length)} of{" "}
              {filtered.length}
            </p>
            <div className="flex items-center gap-2">
              <Button size="sm" onClick={() => setPage(current - 1)} disabled={current <= 1}>
                Previous
              </Button>
              <span className="text-xs text-fg-3 num">
                {current} / {pages}
              </span>
              <Button size="sm" onClick={() => setPage(current + 1)} disabled={current >= pages}>
                Next
              </Button>
            </div>
          </nav>
        )}
      </section>

      <RunDialog
        open={running}
        onClose={() => setRunning(false)}
        models={models.data ?? []}
        providers={providers.data ?? []}
        onQueued={(n) => {
          setQueued(n);
          void qc.invalidateQueries({ queryKey: ["bench"] });
        }}
      />
    </div>
  );
}

function scoreCell(value: number | undefined): string {
  return typeof value === "number" && Number.isFinite(value) ? value.toFixed(0) : "—";
}

function BudgetForm({
  settings,
  providers,
  labelFor,
  onSaved,
}: {
  settings: BenchSettings;
  providers: string[];
  labelFor: (id: string) => string;
  onSaved: () => void;
}) {
  const [form, setForm] = useState<BenchBudgetForm>(() => benchForm(settings, providers));
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);

  useEffect(() => {
    setForm((prev) => mergeBenchProviders(prev, settings, providers));
  }, [providers, settings]);

  const save = useMutation({
    mutationFn: (value: BenchSettings) => api.settings.put("bench", value),
    onSuccess: () => {
      setSaved(true);
      onSaved();
    },
  });
  const send = useOnce((value: BenchSettings) => save.mutateAsync(value));

  function submit(e: FormEvent) {
    e.preventDefault();
    const parsed = parseBenchForm(form);
    if ("error" in parsed) {
      setError(parsed.error);
      setSaved(false);
      return;
    }
    setError(null);
    void send(parsed.value);
  }

  return (
    <form onSubmit={submit} noValidate className="flex flex-col gap-4 px-[22px] pb-5">
      <div className="flex flex-wrap items-end gap-3">
        <Field label="Start time" hint="24-hour, local to this host.">
          {(ids) => (
            <input
              id={ids.id}
              aria-describedby={ids.described}
              value={form.hour}
              onChange={(e) => {
                setForm((f) => ({ ...f, hour: e.target.value }));
                setSaved(false);
              }}
              type="time"
              className="h-10 rounded-xl border border-line-2 bg-panel-2 px-3 text-sm focus:border-lime/50 focus:outline-none"
            />
          )}
        </Field>
        <p className="pb-2.5 text-xs text-fg-3">Requests a provider may use in one night.</p>
      </div>

      {providers.length === 0 && Object.keys(form.budgets).length === 0 ? (
        <p className="text-[13px] text-fg-2">Add a provider first; its budget appears here.</p>
      ) : (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-3 lg:grid-cols-4">
          {Object.keys(form.budgets).map((id) => (
            <Field key={id} label={labelFor(id)}>
              {(ids) => (
                <input
                  id={ids.id}
                  aria-describedby={ids.described}
                  type="number"
                  min={0}
                  step={1}
                  value={form.budgets[id] ?? ""}
                  onChange={(e) => {
                    setForm((f) => ({ ...f, budgets: { ...f.budgets, [id]: e.target.value } }));
                    setSaved(false);
                  }}
                  className="h-10 w-full rounded-xl border border-line-2 bg-panel-2 px-3 text-sm num focus:border-lime/50 focus:outline-none"
                />
              )}
            </Field>
          ))}
        </div>
      )}

      {error && (
        <p role="alert" className="text-[13px] text-bad">
          {error}
        </p>
      )}
      {save.isError && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
          {errorText(save.error)}
        </p>
      )}

      <div className="flex items-center gap-3">
        <Button variant="primary" type="submit" disabled={save.isPending} busy={save.isPending}>
          {save.isPending ? "Saving…" : "Save budget"}
        </Button>
        {saved && !save.isPending && (
          <span role="status" className="text-[13px] text-ok">
            Saved.
          </span>
        )}
      </div>
    </form>
  );
}

function RunDialog({
  open,
  onClose,
  models,
  providers,
  onQueued,
}: {
  open: boolean;
  onClose: () => void;
  models: Model[];
  providers: Provider[];
  onQueued: (queued: number) => void;
}) {
  const [model, setModel] = useState("");
  const [provider, setProvider] = useState("");

  const run = useMutation({
    mutationFn: () => api.bench.run({ model: model || undefined, provider: provider || undefined }),
    onSuccess: (res) => {
      onQueued(res.queued);
      onClose();
    },
  });
  const send = useOnce(() => run.mutateAsync());

  function submit(e: FormEvent) {
    e.preventDefault();
    void send();
  }

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title="Run benchmark"
      width={480}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button
            variant="primary"
            type="submit"
            form="bench-run"
            disabled={run.isPending}
            busy={run.isPending}
          >
            {run.isPending ? "Queueing…" : "Queue run"}
          </Button>
        </>
      }
    >
      <form id="bench-run" onSubmit={submit} noValidate className="flex flex-col gap-4">
        <p className="text-[13px] leading-relaxed text-fg-2">
          Queues one run per selected model inside tonight's per-provider budget.
        </p>
        <Field label="Model" hint="Leave on any to test everything due.">
          {(ids) => (
            <Select
              id={ids.id}
              aria-describedby={ids.described}
              value={model}
              onChange={(e) => setModel(e.target.value)}
            >
              <option value="">Any due model</option>
              {models.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.id}
                </option>
              ))}
            </Select>
          )}
        </Field>
        <Field label="Provider" hint="Leave on any to use the budget of each provider.">
          {(ids) => (
            <Select
              id={ids.id}
              aria-describedby={ids.described}
              value={provider}
              onChange={(e) => setProvider(e.target.value)}
            >
              <option value="">Any provider</option>
              {providers.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.display || kindLabel(p.kind)}
                </option>
              ))}
            </Select>
          )}
        </Field>
        {run.isError && (
          <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
            {errorText(run.error)}
          </p>
        )}
      </form>
    </Dialog>
  );
}
