import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Check, Copy, Play, SlidersHorizontal, Trash2 } from "lucide-react";
import { useState } from "react";
import { api, type Provider, type TestResult } from "../../lib/api";
import {
  formatMs,
  HEALTH_LABEL,
  HEALTH_TONE,
  kindColor,
  providerTitle,
  STRATEGY_LABEL,
} from "../../lib/entities";
import { exact, formatPercent } from "../../lib/observe";
import { Button } from "../../ui/Button";
import { Pill } from "../../ui/Pill";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { SegmentBar } from "../../ui/SegmentBar";
import { errorText } from "../../ui/States";
import { TestPanel } from "../../ui/TestPanel";
import { Toggle } from "../../ui/Toggle";
import { useCopy } from "../shell/clipboard";
import { useShell } from "../shell/ShellContext";

export interface ProviderMetrics {
  requests: number;
  ttftMs?: number;
  successRate?: number;
}

export function ProviderCard({
  provider,
  metrics,
  externalTest,
  onConfigure,
  onDelete,
}: {
  provider: Provider;
  metrics?: ProviderMetrics;
  externalTest?: TestResult | null;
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

  const url = new URL(p.endpoint, caps.api_base).toString();
  const color = kindColor(p.kind);
  const segTotal = p.accounts_total > 0 ? p.accounts_total : p.models;
  const segReady =
    p.accounts_total > 0 ? p.accounts_ready : p.health === "healthy" ? p.models : Math.floor(p.models * 0.75);
  const result = tested ? (test.data ?? null) : (externalTest ?? null);

  return (
    <article
      className={`panel min-w-0 flex flex-col gap-3.5 p-5 sm:p-[22px] ${p.enabled ? "" : "opacity-65"}`}
    >
      <div className="flex items-center gap-3">
        <ProviderLogo kind={p.kind} name={providerTitle(p)} size={42} />
        <div className="min-w-0 flex-1">
          <h2 className="truncate text-[15.5px] font-semibold leading-tight text-fg">{providerTitle(p)}</h2>
          <p className="mt-0.5 truncate text-xs text-fg-3">
            {p.accounts_total > 0
              ? `Pool · ${p.accounts_total} accounts`
              : p.kind === "openai-compat"
                ? `Instance · ${p.id}`
                : STRATEGY_LABEL[p.strategy]}
          </p>
        </div>
        <Toggle
          checked={p.enabled}
          onChange={(next) => toggle.mutate(next)}
          label={`${p.enabled ? "Disable" : "Enable"} ${providerTitle(p)}`}
          disabled={toggle.isPending}
        />
      </div>

      <div className="flex items-center justify-between gap-2.5">
        <Pill tone={HEALTH_TONE[p.health]}>{HEALTH_LABEL[p.health]}</Pill>
        <span className="text-xs text-fg-3">
          {p.enabled ? (p.removable ? "Custom" : "Built in") : "Disabled"}
        </span>
      </div>

      <p className="text-xs text-fg-3 num sm:hidden">
        {metrics ? `${exact(metrics.requests)} req` : `${p.accounts_ready}/${p.accounts_total} ready`}
        {" · "}
        {metrics?.ttftMs !== undefined ? formatMs(metrics.ttftMs) : `${p.models} models`}
        {metrics?.successRate !== undefined ? ` · ${formatPercent(metrics.successRate)}` : ""}
      </p>

      <div className="hidden grid-cols-3 gap-2 sm:grid">
        <Stat label="Requests" value={metrics ? exact(metrics.requests) : "0"} />
        <Stat label="TTFT p50" value={metrics?.ttftMs !== undefined ? formatMs(metrics.ttftMs) : "—"} />
        <Stat
          label="Success"
          value={metrics?.successRate !== undefined ? formatPercent(metrics.successRate) : "—"}
        />
      </div>

      <div className="flex flex-col gap-1.5">
        <SegmentBar ready={segReady} total={segTotal} color={color} maxSlots={12} />
        <p className="text-xs text-fg-3 num">
          {p.accounts_total > 0
            ? `${p.accounts_ready} of ${p.accounts_total} accounts ready`
            : `${p.models} models`}
        </p>
      </div>

      <div className="hidden h-px bg-line sm:block" />

      <dl className="hidden flex-col gap-2 text-[12.5px] sm:flex">
        <Row label="Strategy" value={STRATEGY_LABEL[p.strategy]} />
        <Row
          label="Limits"
          value={`${p.gates.rpm != null ? `${p.gates.rpm} RPM` : "No RPM limit"} · ${p.gates.concurrency} parallel`}
        />
        <div className="flex items-center justify-between gap-2">
          <dt className="text-fg-3">Endpoint</dt>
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

      <div className="mt-auto flex items-center gap-2 pt-1">
        <Button
          size="sm"
          className="flex-1"
          onClick={() => test.mutate()}
          disabled={test.isPending}
          busy={test.isPending}
        >
          <Play size={12} />
          {test.isPending ? "Testing…" : "Test"}
        </Button>
        <Button size="sm" className="flex-1" onClick={onConfigure}>
          <SlidersHorizontal size={12} />
          Configure
        </Button>
        {p.removable && (
          <Button
            size="sm"
            variant="ghost"
            className="px-2 text-bad hover:text-bad"
            onClick={onDelete}
            aria-label={`Delete ${providerTitle(p)}`}
          >
            <Trash2 size={14} />
          </Button>
        )}
      </div>

      {test.isError && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-xs text-bad">
          {errorText(test.error)}
        </p>
      )}
      {result && <TestPanel result={result} />}
    </article>
  );
}

function Stat({ label, value }: { label: string; value: string }) {
  return (
    <div className="rounded-[12px] border border-line/70 bg-panel-2 px-2.5 py-2">
      <p className="text-[10.5px] text-fg-3">{label}</p>
      <p className="mt-0.5 truncate text-[15px] font-semibold num">{value}</p>
    </div>
  );
}

function Row({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex items-center justify-between gap-2">
      <dt className="text-fg-3">{label}</dt>
      <dd className="truncate font-medium text-fg-2 num">{value}</dd>
    </div>
  );
}
