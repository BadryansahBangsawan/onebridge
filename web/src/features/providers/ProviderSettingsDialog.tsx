import { type QueryClient, useMutation, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import type { Gates, Provider, Strategy } from "../../lib/api";
import { providerTitle, STRATEGY_HINT, STRATEGY_LABEL } from "../../lib/entities";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { Field, Select, TextInput } from "../../ui/Fields";
import { Segmented } from "../../ui/Segmented";
import { errorText } from "../../ui/States";
import { Toggle } from "../../ui/Toggle";
import { type ProviderV3, providersApi, type UnknownModelsMode } from "./api";

const STRATEGIES: Strategy[] = ["rotate", "lru", "priority", "fill-first", "sticky"];
type GateKey = "rpm" | "concurrency" | "queue_wait_ms" | "min_interval_ms";
const GATE_LABEL: Record<GateKey, string> = {
  rpm: "Requests / minute",
  concurrency: "Parallel requests",
  queue_wait_ms: "Queue wait (ms)",
  min_interval_ms: "Min gap (ms)",
};

export function ProviderSettingsDialog({
  provider,
  onClose,
}: {
  provider: Provider | null;
  onClose: () => void;
}) {
  const qc = useQueryClient();
  const open = provider !== null;

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={provider ? `Configure ${providerTitle(provider)}` : "Configure provider"}
      width={520}
    >
      {/* Keyed by provider so the form starts from that provider's values each time. */}
      {provider && <SettingsForm key={provider.id} provider={provider} onClose={onClose} qc={qc} />}
    </Dialog>
  );
}

function SettingsForm({
  provider,
  onClose,
  qc,
}: {
  provider: Provider;
  onClose: () => void;
  qc: QueryClient;
}) {
  const p3 = provider as ProviderV3;
  const [strategy, setStrategy] = useState<Strategy>(provider.strategy);
  const [gates, setGates] = useState<Gates>(provider.gates);
  const [reserve, setReserve] = useState(provider.gates.reserve_percent ?? 5);
  const [display, setDisplay] = useState(provider.display);
  const initialUnknown =
    (p3.unknown_models ?? (provider.settings.unknown_models as UnknownModelsMode | undefined)) === "strict"
      ? "strict"
      : "passthrough";
  const [unknownModels, setUnknownModels] = useState<UnknownModelsMode>(initialUnknown);
  const autoAd = provider.settings.auto_ad === true;
  const [autoAdOn, setAutoAdOn] = useState(autoAd);
  const [error, setError] = useState<string | null>(null);

  const save = useMutation({
    mutationFn: () =>
      providersApi.update(provider.id, {
        strategy,
        gates: {
          rpm: gates.rpm,
          concurrency: gates.concurrency,
          queue_wait_ms: gates.queue_wait_ms,
          min_interval_ms: gates.min_interval_ms,
          ...(strategy === "sticky" ? { reserve_percent: reserve } : {}),
        },
        display: display.trim() || undefined,
        ...(provider.kind === "openai-compat" ? { unknown_models: unknownModels } : {}),
        ...(provider.kind === "freepi" ? { settings: { ...provider.settings, auto_ad: autoAdOn } } : {}),
      }),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["providers"] });
      onClose();
    },
  });

  function submit(e: FormEvent) {
    e.preventDefault();
    for (const [key, value] of Object.entries({
      rpm: gates.rpm,
      concurrency: gates.concurrency,
      queue_wait_ms: gates.queue_wait_ms,
      min_interval_ms: gates.min_interval_ms,
    })) {
      if (!Number.isFinite(value) || value < 0) {
        setError(`${GATE_LABEL[key as GateKey]} must be zero or more.`);
        return;
      }
    }
    if (strategy === "sticky" && (!Number.isInteger(reserve) || reserve < 0 || reserve > 100)) {
      setError("Reserve must be a whole percent between 0 and 100.");
      return;
    }
    setError(null);
    save.mutate();
  }

  return (
    <form onSubmit={submit} noValidate className="flex flex-col gap-4">
      <Field label="Display name">
        {(ids) => (
          <TextInput
            {...ids}
            value={display}
            onChange={(e) => setDisplay(e.target.value)}
            autoComplete="off"
          />
        )}
      </Field>

      <Field label="Strategy" hint={STRATEGY_HINT[strategy]}>
        {(ids) => (
          <Select {...ids} value={strategy} onChange={(e) => setStrategy(e.target.value as Strategy)}>
            {STRATEGIES.map((s) => (
              <option key={s} value={s}>
                {STRATEGY_LABEL[s]}
              </option>
            ))}
          </Select>
        )}
      </Field>

      <fieldset className="flex flex-col gap-3">
        <legend className="mb-1 text-[13px] font-medium">Gates</legend>
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          {(Object.keys(GATE_LABEL) as GateKey[]).map((key) => (
            <Field key={key} label={GATE_LABEL[key]}>
              {(ids) => (
                <TextInput
                  {...ids}
                  type="number"
                  min={0}
                  step={1}
                  value={gates[key] ?? 0}
                  onChange={(e) => setGates((g) => ({ ...g, [key]: Number(e.target.value) }))}
                  className="num"
                />
              )}
            </Field>
          ))}
        </div>
        {strategy === "sticky" && (
          <Field
            label="Reserve %"
            hint="Hand the account over once its lowest quota bucket drops to this percent."
          >
            {(ids) => (
              <TextInput
                {...ids}
                type="number"
                min={0}
                max={100}
                step={1}
                value={reserve}
                onChange={(e) => setReserve(Number(e.target.value))}
                className="num"
              />
            )}
          </Field>
        )}
      </fieldset>

      {provider.kind === "openai-compat" && (
        <div className="flex flex-col gap-[7px]">
          <span className="text-[13px] font-medium text-fg-2">Unknown models</span>
          <Segmented
            ariaLabel="Unknown models"
            surface="inset"
            fullWidth
            value={unknownModels}
            onChange={setUnknownModels}
            options={[
              { value: "passthrough", label: "Passthrough" },
              { value: "strict", label: "Strict 404" },
            ]}
          />
        </div>
      )}

      {provider.kind === "freepi" && (
        <div className="flex items-center justify-between gap-4 rounded-xl border border-line px-3 py-2.5">
          <div>
            <p className="text-[13px] font-medium">Report ads</p>
            <p className="text-xs text-fg-3">Send ad impressions for accounts that need them.</p>
          </div>
          <Toggle checked={autoAdOn} onChange={setAutoAdOn} label="Report ads" />
        </div>
      )}

      {error && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
          {error}
        </p>
      )}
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
          {save.isPending ? "Saving…" : "Save"}
        </Button>
      </div>
    </form>
  );
}
