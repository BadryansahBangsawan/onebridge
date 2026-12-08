import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Check, ChevronDown, Copy, Play, SlidersHorizontal, Trash2 } from "lucide-react";
import { useState } from "react";
import { type Account, api, type Provider, type TestAllItem, type TestResult } from "../../lib/api";
import { HEALTH_LABEL, HEALTH_TONE, kindColor, providerTitle, STRATEGY_LABEL } from "../../lib/entities";
import { exact } from "../../lib/observe";
import { isLoginFlowKind, summarizeProviderAccounts } from "../../lib/providerHealth";
import { Button } from "../../ui/Button";
import { Pill } from "../../ui/Pill";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { SegmentBar } from "../../ui/SegmentBar";
import { errorText } from "../../ui/States";
import { TestPanel } from "../../ui/TestPanel";
import { Toggle } from "../../ui/Toggle";
import { useCopy } from "../shell/clipboard";
import { useShell } from "../shell/ShellContext";

export interface ExternalProviderTest {
  run: number;
  item: TestAllItem;
}

function compactMs(ms: number | null | undefined): string {
  if (ms === null || ms === undefined) return "—";
  if (ms < 1000) return `${Math.round(ms)}ms`;
  return `${(ms / 1000).toFixed(1)} s`;
}

function formatSuccessRate(rate: number | null | undefined): string {
  if (rate === null || rate === undefined || !Number.isFinite(rate)) return "—";
  const pct = Math.max(0, Math.min(100, rate * 100));
  if (pct === 0 || pct === 100) return `${pct}%`;
  return `${(Math.round(pct * 10) / 10).toFixed(1).replace(/\.0$/, "")}%`;
}

function toTestResult(item: TestAllItem, fallbackTitle: string): TestResult {
  if (item.ok) {
    return {
      ok: true,
      model: item.model ?? fallbackTitle,
      latency_ms: item.latency_ms ?? 0,
    };
  }
  const code = item.error ?? "test_failed";
  const message =
    code === "no_active_account"
      ? "No active account available for this provider."
      : code === "disabled"
        ? "Provider is disabled."
        : code;
  return {
    ok: false,
    model: item.model ?? fallbackTitle,
    latency_ms: item.latency_ms ?? 0,
    error: { code, message },
  };
}

export function ProviderCard({
  provider,
  accounts,
  now = Date.now(),
  externalTest,
  onConfigure,
  onDelete,
  onReloginAccount,
  onResumeAccounts,
  resuming = false,
  resumeError = null,
}: {
  provider: Provider;
  accounts?: Account[];
  now?: number;
  externalTest?: ExternalProviderTest | null;
  onConfigure: () => void;
  onDelete: () => void;
  onReloginAccount?: (account: Account) => void;
  onResumeAccounts?: (accounts: Account[]) => void;
  resuming?: boolean;
  resumeError?: string | null;
}) {
  const { caps } = useShell();
  const qc = useQueryClient();
  const { state: copyState, copy } = useCopy();
  const [localTestRun, setLocalTestRun] = useState(0);
  const p = provider;
  const stats = p.stats_24h;
  const {
    expired,
    paused,
    quarantined,
    exhausted,
    cooling,
    degraded,
    unknown,
    modelCooling,
    accountBlockedCount,
  } = summarizeProviderAccounts(accounts ?? [], now);
  const firstExpired = expired[0] ?? null;
  const loginFlow = isLoginFlowKind(p.kind);
  const accountsDisabled = p.accounts_disabled ?? 0;
  const unexplainedBlocked = Math.max(0, (p.accounts_blocked ?? 0) - accountBlockedCount);

  const toggle = useMutation({
    mutationFn: (enabled: boolean) => api.providers.update(p.id, { enabled }),
    onSettled: () => qc.invalidateQueries({ queryKey: ["providers"] }),
  });
  const autoAdToggle = useMutation({
    mutationFn: (autoAd: boolean) =>
      api.providers.update(p.id, { settings: { ...p.settings, auto_ad: autoAd } }),
    onSettled: () => qc.invalidateQueries({ queryKey: ["providers"] }),
  });
  const test = useMutation({
    mutationFn: () => api.providers.test(p.id),
    onSuccess: () => setLocalTestRun((externalTest?.run ?? 0) + 1),
  });

  const url = new URL(p.endpoint, caps.api_base).toString();
  const color = kindColor(p.kind);
  const segTotal = p.accounts_total > 0 ? p.accounts_total : p.models;
  const segReady =
    p.accounts_total > 0
      ? p.accounts_ready
      : p.health === "healthy"
        ? p.models
        : p.health === "idle" || p.health === "down"
          ? 0
          : Math.floor(p.models * 0.75);
  const statusNotes: string[] = [];
  if (cooling.length > 0) statusNotes.push(`${cooling.length} cooling down`);
  if (exhausted.length > 0) statusNotes.push(`${exhausted.length} exhausted`);
  if (degraded.length > 0) statusNotes.push(`${degraded.length} degraded`);
  if (unknown.length > 0) statusNotes.push(`${unknown.length} unknown`);
  if (unexplainedBlocked > 0) statusNotes.push(`${unexplainedBlocked} blocked`);
  if (modelCooling.length > 0) statusNotes.push(`${modelCooling.length} cooling (model)`);
  const onlyModelCooling =
    modelCooling.length > 0 &&
    cooling.length === 0 &&
    exhausted.length === 0 &&
    degraded.length === 0 &&
    unknown.length === 0 &&
    unexplainedBlocked === 0;
  const hasCallouts =
    firstExpired !== null || paused.length > 0 || quarantined.length > 0 || statusNotes.length > 0;
  const result =
    localTestRun > (externalTest?.run ?? 0)
      ? (test.data ?? null)
      : externalTest
        ? toTestResult(externalTest.item, providerTitle(p))
        : null;
  const autoAdOn = p.settings.auto_ad === true;

  return (
    <article
      className={`panel flex min-w-0 flex-col gap-3 p-4 sm:gap-4 sm:p-[22px] ${p.enabled ? "" : "opacity-65"}`}
    >
      <div className="flex items-center gap-3">
        <ProviderLogo kind={p.kind} name={providerTitle(p)} size={40} />
        <button
          type="button"
          onClick={onConfigure}
          className="min-w-0 flex-1 text-left sm:pointer-events-none"
        >
          <h2 className="truncate text-[15px] leading-tight font-semibold text-fg sm:text-[15.5px]">
            {providerTitle(p)}
          </h2>
          <p className="mt-0.5 truncate text-xs text-fg-3">
            {p.accounts_total > 0
              ? `Pool · ${p.accounts_total} ${p.accounts_total === 1 ? "account" : "accounts"}`
              : p.kind === "openai-compat"
                ? `Instance · ${p.id}`
                : STRATEGY_LABEL[p.strategy]}
          </p>
        </button>
        <Toggle
          checked={p.enabled}
          onChange={(next) => toggle.mutate(next)}
          label={`${p.enabled ? "Disable" : "Enable"} ${providerTitle(p)}`}
          disabled={toggle.isPending}
        />
      </div>

      <div className="flex items-center justify-between gap-2.5">
        <Pill tone={HEALTH_TONE[p.health]}>{HEALTH_LABEL[p.health]}</Pill>
        <span className="hidden text-xs text-fg-3 sm:inline">
          {p.enabled ? (p.removable ? "Custom" : "Built in") : "Disabled"}
        </span>
        <span className="truncate text-xs text-fg-2 num sm:hidden">
          {stats ? `${exact(stats.requests)} req` : `${p.accounts_ready}/${p.accounts_total} ready`}
          {stats?.ttft_p50_ms != null ? ` · ${compactMs(stats.ttft_p50_ms)}` : ""}
          {stats?.success_rate != null ? ` · ${formatSuccessRate(stats.success_rate)}` : ""}
        </span>
      </div>

      <div className="hidden grid-cols-3 gap-2 sm:grid">
        <Stat label="Requests 24h" value={stats ? exact(stats.requests) : "—"} />
        <Stat label="TTFT p50" value={compactMs(stats?.ttft_p50_ms)} />
        <Stat label="Success" value={formatSuccessRate(stats?.success_rate)} />
      </div>

      <div className="flex flex-col gap-1.5">
        <SegmentBar ready={segReady} total={segTotal} color={color} maxSlots={12} height={6} />
        <p className="text-xs text-fg-3 num">
          {p.accounts_total > 0 ? (
            <>
              {p.accounts_ready} of {p.accounts_total} {p.accounts_total === 1 ? "account" : "accounts"} ready
              {accountsDisabled > 0 ? ` · ${accountsDisabled} disabled` : ""}
            </>
          ) : (
            `${p.models} ${p.models === 1 ? "model" : "models"}`
          )}
        </p>
      </div>

      {hasCallouts && (
        <div className="flex flex-col gap-1.5">
          {firstExpired && (
            <div className="flex items-center justify-between gap-2 rounded-xl border border-bad/25 bg-bad/10 px-3 py-2 text-xs text-bad">
              <span className="min-w-0 leading-snug num">
                {expired.length} expired ·{" "}
                {loginFlow ? (expired.length === 1 ? "needs login" : "need login") : "update key"}
              </span>
              {onReloginAccount && (
                <button
                  type="button"
                  onClick={() => onReloginAccount(firstExpired)}
                  className="inline-flex h-7 shrink-0 items-center rounded-[9px] bg-lime px-2.5 text-[11.5px] font-semibold text-ink transition-colors hover:bg-lime-hover"
                >
                  {loginFlow ? "Re-login" : "Update key"}
                </button>
              )}
            </div>
          )}
          {paused.length > 0 && (
            <div className="flex items-center justify-between gap-2 rounded-xl border border-line-2 bg-panel-2 px-3 py-2 text-xs text-fg-2">
              <span className="min-w-0 leading-snug num">
                {paused.length} paused{p.accounts_ready === 0 && expired.length === 0 ? " · not serving" : ""}
              </span>
              {onResumeAccounts && (
                <button
                  type="button"
                  onClick={() => onResumeAccounts(paused)}
                  disabled={resuming}
                  className="inline-flex h-7 shrink-0 items-center rounded-[9px] border border-line-3 bg-panel px-2.5 text-[11.5px] font-semibold text-fg transition-colors hover:border-lime/50 hover:text-lime disabled:opacity-50"
                >
                  {resuming ? "Resuming…" : paused.length === 1 ? "Resume" : "Resume all"}
                </button>
              )}
            </div>
          )}
          {quarantined.length > 0 && (
            <div className="flex items-center justify-between gap-2 rounded-xl border border-bad/25 bg-bad/10 px-3 py-2 text-xs text-bad">
              <span className="min-w-0 leading-snug num">{quarantined.length} quarantined</span>
              {onResumeAccounts && (
                <button
                  type="button"
                  onClick={() => onResumeAccounts(quarantined)}
                  disabled={resuming}
                  className="inline-flex h-7 shrink-0 items-center rounded-[9px] border border-bad/30 bg-panel px-2.5 text-[11.5px] font-semibold text-fg transition-colors hover:border-lime/50 hover:text-lime disabled:opacity-50"
                >
                  {resuming ? "Unlocking…" : quarantined.length === 1 ? "Unlock" : "Unlock all"}
                </button>
              )}
            </div>
          )}
          {statusNotes.length > 0 && (
            <p
              className={`rounded-xl border px-3 py-2 text-xs num ${
                onlyModelCooling
                  ? "border-line-2 bg-panel-2 text-fg-2"
                  : p.accounts_ready === 0 && (exhausted.length > 0 || unexplainedBlocked > 0)
                    ? "border-bad/25 bg-bad/10 text-bad"
                    : "border-warn/25 bg-warn/10 text-warn"
              }`}
            >
              {statusNotes.join(" · ")}
            </p>
          )}
        </div>
      )}

      <div className="hidden h-px bg-line sm:block" />

      <dl className="hidden flex-col gap-2 text-[12.5px] sm:flex">
        <div className="flex items-center justify-between gap-2">
          <dt className="text-fg-3">Strategy</dt>
          <dd>
            <button
              type="button"
              onClick={onConfigure}
              className="inline-flex items-center gap-1 font-medium text-fg-2 transition-colors hover:text-fg"
            >
              <span>{STRATEGY_LABEL[p.strategy]}</span>
              <ChevronDown size={13} className="text-fg-3" />
            </button>
          </dd>
        </div>
        <Row
          label="Limits"
          value={`${p.gates.rpm != null ? `${p.gates.rpm} RPM` : "No RPM limit"} · ${p.gates.concurrency} parallel`}
        />
        {p.kind === "freepi" && (
          <div className="flex items-center justify-between gap-2">
            <dt className="text-fg-3">Report ads</dt>
            <dd>
              <Toggle
                checked={autoAdOn}
                onChange={(next) => autoAdToggle.mutate(next)}
                label="Report ads"
                disabled={autoAdToggle.isPending}
              />
            </dd>
          </div>
        )}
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

      <div className="mt-auto hidden items-center gap-2 pt-1 sm:flex">
        <Button
          size="sm"
          className="h-[34px] px-3.5 text-[13px]"
          onClick={() => test.mutate()}
          disabled={test.isPending}
          busy={test.isPending}
        >
          <Play size={13} />
          {test.isPending ? "Testing…" : "Test"}
        </Button>
        <Button size="sm" className="h-[34px] px-3.5 text-[13px]" onClick={onConfigure}>
          <SlidersHorizontal size={13} />
          Configure
        </Button>
        {p.removable && (
          <Button
            size="sm"
            variant="ghost"
            className="ml-auto h-[34px] px-2 text-bad hover:text-bad"
            onClick={onDelete}
            aria-label={`Delete ${providerTitle(p)}`}
          >
            <Trash2 size={14} />
          </Button>
        )}
      </div>

      {(test.isError || autoAdToggle.isError || resumeError) && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-xs text-bad">
          {resumeError ?? errorText(test.error ?? autoAdToggle.error)}
        </p>
      )}
      {result && <TestPanel result={result} />}
    </article>
  );
}

function Stat({ label, value }: { label: string; value: string }) {
  return (
    <div className="min-w-0 rounded-[14px] bg-panel-2 px-2 py-2.5">
      <p className="truncate text-[11px] text-fg-3">{label}</p>
      <p className="mt-1 truncate text-[15px] leading-none font-semibold text-fg num">{value}</p>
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
