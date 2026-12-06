import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Check, Copy } from "lucide-react";
import { useState } from "react";
import { api, type Provider } from "../../lib/api";
import { HEALTH_LABEL, HEALTH_TONE, providerTitle, STRATEGY_LABEL } from "../../lib/entities";
import { Button } from "../../ui/Button";
import { Pill } from "../../ui/Pill";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { errorText } from "../../ui/States";
import { TestPanel } from "../../ui/TestPanel";
import { Toggle } from "../../ui/Toggle";
import { useCopy } from "../shell/clipboard";
import { useShell } from "../shell/ShellContext";

export function ProviderCard({
  provider,
  onConfigure,
  onDelete,
}: {
  provider: Provider;
  onConfigure: () => void;
  onDelete: () => void;
}) {
  const { caps } = useShell();
  const qc = useQueryClient();
  const { state: copyState, copy } = useCopy();
  const [tested, setTested] = useState(false);
  const p = provider;

  const toggle = useMutation({
    mutationFn: (enabled: boolean) => api.providers.update(p.id, { enabled }),
    onSettled: () => qc.invalidateQueries({ queryKey: ["providers"] }),
  });
  const test = useMutation({
    mutationFn: () => api.providers.test(p.id),
    onSuccess: () => setTested(true),
  });

  const readyPct = p.accounts_total > 0 ? (p.accounts_ready / p.accounts_total) * 100 : 0;
  const url = new URL(p.endpoint, caps.api_base).toString();

  return (
    <article className={`panel flex flex-col gap-4 p-[22px] ${p.enabled ? "" : "opacity-70"}`}>
      <div className="flex items-center gap-3">
        <ProviderLogo kind={p.kind} name={providerTitle(p)} size={44} />
        <div className="min-w-0 flex-1">
          <h2 className="truncate text-base font-semibold">{providerTitle(p)}</h2>
          <p className="truncate text-xs text-fg-3">
            {p.kind === "openai-compat" ? `Instance · ${p.id}` : STRATEGY_LABEL[p.strategy]}
          </p>
        </div>
        <Toggle
          checked={p.enabled}
          onChange={(next) => toggle.mutate(next)}
          label={`${p.enabled ? "Disable" : "Enable"} ${providerTitle(p)}`}
          disabled={toggle.isPending}
        />
      </div>

      <div className="flex items-center justify-between gap-3">
        <Pill tone={HEALTH_TONE[p.health]}>{HEALTH_LABEL[p.health]}</Pill>
        <span className="text-xs text-fg-3">
          {p.enabled ? (p.removable ? "Custom instance" : "Built in") : "Disabled"}
        </span>
      </div>

      <div className="flex gap-2">
        <Stat label="Ready" value={`${p.accounts_ready}/${p.accounts_total}`} />
        <Stat label="Models" value={String(p.models)} />
      </div>

      <div className="flex flex-col gap-2">
        <div
          aria-hidden
          className="h-1.5 overflow-hidden rounded-full bg-line-2"
          title={`${p.accounts_ready} of ${p.accounts_total} accounts ready`}
        >
          <div className="h-full rounded-full bg-lime" style={{ width: `${readyPct}%` }} />
        </div>
        <p className="text-xs text-fg-3">
          {p.accounts_ready} of {p.accounts_total} accounts ready
        </p>
      </div>

      <div className="h-px bg-line" />

      <dl className="flex flex-col gap-2 text-[13px]">
        <Row label="Strategy" value={STRATEGY_LABEL[p.strategy]} />
        <Row label="Limits" value={`${p.gates.rpm} RPM · ${p.gates.concurrency} parallel`} />
        <div className="flex items-center justify-between gap-2">
          <dt className="text-fg-2">Endpoint</dt>
          <dd className="flex min-w-0 items-center gap-1.5">
            <span className="truncate font-medium text-fg-2 num" title={url}>
              {p.endpoint}
            </span>
            <button
              type="button"
              onClick={() => copy(url)}
              aria-label={`Copy endpoint for ${providerTitle(p)}`}
              className="grid size-6 shrink-0 place-items-center rounded-md text-fg-3 hover:bg-panel-2 hover:text-fg"
            >
              {copyState === "copied" ? <Check size={13} className="text-ok" /> : <Copy size={13} />}
            </button>
            <span className="sr-only" aria-live="polite">
              {copyState === "copied" ? "Copied" : copyState === "failed" ? "Copy failed" : ""}
            </span>
          </dd>
        </div>
      </dl>

      <div className="mt-auto flex flex-wrap gap-2">
        <Button size="sm" onClick={() => test.mutate()} disabled={test.isPending} busy={test.isPending}>
          {test.isPending ? "Testing…" : "Test"}
        </Button>
        <Button size="sm" onClick={onConfigure}>
          Configure
        </Button>
        {p.removable && (
          <Button size="sm" variant="ghost" className="text-bad hover:text-bad" onClick={onDelete}>
            Delete
          </Button>
        )}
      </div>

      {test.isError && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-xs text-bad">
          {errorText(test.error)}
        </p>
      )}
      {tested && <TestPanel result={test.data ?? null} />}
    </article>
  );
}

function Stat({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex-1 rounded-[14px] bg-panel-2 px-3 py-2.5">
      <p className="text-[11px] text-fg-3">{label}</p>
      <p className="mt-0.5 text-lg font-semibold num">{value}</p>
    </div>
  );
}

function Row({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex items-center justify-between gap-2">
      <dt className="text-fg-2">{label}</dt>
      <dd className="truncate font-medium">{value}</dd>
    </div>
  );
}
