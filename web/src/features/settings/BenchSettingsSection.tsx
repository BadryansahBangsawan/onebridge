import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useState } from "react";
import { api, type BenchSettings } from "../../lib/api";
import { kindLabel } from "../../lib/entities";
import { providersQuery, settingQuery } from "../../lib/queries";
import { useOnce } from "../../lib/useOnce";
import { Field } from "../../ui/Fields";
import { Skeleton } from "../../ui/States";
import { type BenchBudgetForm, benchForm, mergeBenchProviders, parseBenchForm } from "../models/bench";
import { FormFooter, LoadError, Section } from "./Section";

export function BenchSettingsSection() {
  const qc = useQueryClient();
  const settings = useQuery(settingQuery("bench"));
  const providers = useQuery(providersQuery);

  const providerIds = (providers.data ?? []).map((p) => p.id);
  const providerName = (id: string) => {
    const found = (providers.data ?? []).find((p) => p.id === id);
    return found?.display || kindLabel(found?.kind ?? id);
  };

  return (
    <Section
      id="bench-settings"
      title="Nightly benchmark"
      description="Scored suite for models that are new or older than seven days. Requests per provider each night; 0 skips a provider."
    >
      {settings.isPending && <Skeleton className="h-32" />}
      {settings.isError && (
        <LoadError error={settings.error} onRetry={() => settings.refetch()} retrying={settings.isFetching} />
      )}
      {settings.data && (
        <BenchBudgetEditor
          settings={settings.data}
          providers={providerIds}
          labelFor={providerName}
          onSaved={() => void qc.invalidateQueries({ queryKey: ["settings", "bench"] })}
        />
      )}
    </Section>
  );
}

function BenchBudgetEditor({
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
    <form onSubmit={submit} noValidate className="flex flex-col gap-4">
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
                save.reset();
              }}
              type="time"
              className="h-10 rounded-xl border border-line-2 bg-panel-2 px-3 text-sm focus:border-lime/50 focus:outline-none"
            />
          )}
        </Field>
        <p className="pb-2.5 text-xs text-fg-3">Requests a provider may spend per night.</p>
      </div>

      {providers.length === 0 && Object.keys(form.budgets).length === 0 ? (
        <p className="text-[13px] text-fg-3">Add a provider first; its nightly budget appears here.</p>
      ) : (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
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
                    save.reset();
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

      <FormFooter
        saved={saved && !save.isPending}
        error={save.error}
        pending={save.isPending}
        label="Save budget"
        submit
      />
    </form>
  );
}
