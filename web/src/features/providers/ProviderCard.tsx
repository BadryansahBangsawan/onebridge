import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Boxes, Check, ChevronDown, Copy, Play, Plus, SlidersHorizontal, Trash2, Users } from "lucide-react";
import { useState } from "react";
import { ProviderAvatar } from "../../components/ProviderAvatar";
import { type Account, api, type TestAllItem, type TestResult } from "../../lib/api";
import { HEALTH_LABEL, HEALTH_TONE, kindColor, providerTitle, STRATEGY_LABEL } from "../../lib/entities";
import { exact } from "../../lib/observe";
import { isLoginFlowKind, summarizeProviderAccounts } from "../../lib/providerHealth";
import { Button } from "../../ui/Button";
import { HoverCard } from "../../ui/motion";
import { Pill } from "../../ui/Pill";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { SegmentBar } from "../../ui/SegmentBar";
import { errorText } from "../../ui/States";
import { TestPanel } from "../../ui/TestPanel";
import { Toggle } from "../../ui/Toggle";
import { useCopy } from "../shell/clipboard";
import { useShell } from "../shell/ShellContext";
import type { ProviderV3 } from "./api";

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

function formatUptimePct(pct: number | null | undefined): string | null {
  if (pct === null || pct === undefined || !Number.isFinite(pct)) return null;
  const clamped = Math.max(0, Math.min(100, pct));
  return `${(Math.round(clamped * 10) / 10).toFixed(1).replace(/\.0$/, "")}% uptime`;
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

export interface ProviderCardProps {
  provider: ProviderV3;
  accounts?: Account[];
  now?: number;
  externalTest?: ExternalProviderTest | null;
  onConfigure: () => void;
  onDelete?: () => void;
  onReloginAccount?: (account: Account) => void;
  onResumeAccounts?: (accounts: Account[]) => void;
  resuming?: boolean;
  resumeError?: string | null;
}

export function ProviderCard({
  provider,
  accounts,
  now = Date.now(),
  externalTest,
  onConfigure,
  onReloginAccount,
  onResumeAccounts,
  resuming = false,
  resumeError = null,
}: ProviderCardProps) {
  const { caps } = useShell();
  const qc = useQueryClient();
  const { state: copyState, copy } = useCopy();
  const [localTestRun, setLocalTestRun] = useState(0);
  const p = provider;
  const stats = p.stats_24h;
  const agy = p.kind === "antigravity" ? p.antigravity : undefined;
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
  const uptimeText = formatUptimePct(stats?.uptime_pct);
  const metaRight = !p.enabled
    ? "Disabled"
    : uptimeText
      ? uptimeText
      : stats && stats.requests > 0
        ? `${exact(stats.requests)} req · 24h`
        : p.removable
          ? "Custom"
          : "Built in";

  return (
    <HoverCard className="h-full">
      <article
        className={`panel flex h-full min-w-0 flex-col gap-3.5 p-4 sm:p-[20px] ${p.enabled ? "" : "opacity-65"}`}
      >
        <div className="flex items-center gap-3">
          <button
            type="button"
            onClick={onConfigure}
            aria-label={`Configure ${providerTitle(p)} avatar`}
            title={`Configure ${providerTitle(p)}`}
            className="shrink-0 rounded-xl transition-transform hover:scale-[1.03] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-lime"
          >
            <ProviderLogo kind={p.kind} name={providerTitle(p)} profile={p.profile} size={38} />
          </button>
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
                : p.kind === "free"
                  ? "No login · OpenCode + Kilo"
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
          <span className="truncate text-xs text-fg-3 num">{metaRight}</span>
        </div>

        {agy ? (
          <div className="grid grid-cols-3 gap-2">
            <Stat label="Switches" value={exact(agy.switches_24h)} />
            <Stat
              label="Weekly left"
              value={agy.weekly_left_pct != null ? `${Math.round(agy.weekly_left_pct)}%` : "—"}
            />
            <Stat
              label="Reserve"
              value={
                agy.reserve != null
                  ? `${agy.reserve}%`
                  : p.gates.reserve_percent != null
                    ? `${p.gates.reserve_percent}%`
                    : "—"
              }
            />
          </div>
        ) : (
          <div className="grid grid-cols-3 gap-2">
            <Stat label="Requests" value={stats ? exact(stats.requests) : "—"} />
            <Stat label="TTFT p50" value={compactMs(stats?.ttft_p50_ms)} />
            <Stat label="Success" value={formatSuccessRate(stats?.success_rate)} />
          </div>
        )}

        <div className="flex flex-col gap-1.5">
          <SegmentBar ready={segReady} total={segTotal} color={color} maxSlots={12} height={6} />
          <p className="text-xs text-fg-3 num">
            {p.accounts_total > 0 ? (
              <>
                {p.accounts_ready} of {p.accounts_total} {p.accounts_total === 1 ? "account" : "accounts"}{" "}
                ready
                {accountsDisabled > 0 ? ` · ${accountsDisabled} disabled` : ""}
              </>
            ) : (
              // A built-in without an account answers nothing, however many models it lists.
              `No accounts yet · ${p.models} ${p.models === 1 ? "model" : "models"}`
            )}
          </p>
        </div>

        {hasCallouts && (
          <ProviderCallouts
            p={p}
            firstExpired={firstExpired}
            expiredCount={expired.length}
            loginFlow={loginFlow}
            paused={paused}
            quarantined={quarantined}
            statusNotes={statusNotes}
            onlyModelCooling={onlyModelCooling}
            exhaustedCount={exhausted.length}
            unexplainedBlocked={unexplainedBlocked}
            onReloginAccount={onReloginAccount}
            onResumeAccounts={onResumeAccounts}
            resuming={resuming}
          />
        )}

        <div className="h-px bg-line/80" />

        <dl className="flex flex-col gap-2 text-[12.5px]">
          <div className="flex items-center justify-between gap-2">
            <dt className="text-fg-3">Strategy</dt>
            <dd>
              <button
                type="button"
                onClick={onConfigure}
                className="inline-flex items-center gap-1 font-medium text-fg-2 transition-colors hover:text-fg num"
              >
                <span>
                  {STRATEGY_LABEL[p.strategy]}
                  {(p.gates.rpm ?? 0) > 0 ? ` · ${p.gates.rpm} RPM` : ` · ${p.gates.concurrency} parallel`}
                </span>
                <ChevronDown size={13} className="text-fg-3" />
              </button>
            </dd>
          </div>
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
            <dt className="text-fg-3">Compat endpoint</dt>
            <dd className="flex min-w-0 items-center gap-1 rounded-lg border border-line bg-panel-2 px-2 py-0.5">
              <span className="truncate font-mono text-[11.5px] text-fg-2 num" title={url}>
                {p.endpoint}
              </span>
              <button
                type="button"
                onClick={() => copy(url)}
                aria-label={`Copy endpoint for ${providerTitle(p)}`}
                className="grid size-5 shrink-0 place-items-center rounded text-fg-3 hover:text-fg"
              >
                {copyState === "copied" ? <Check size={12} className="text-ok" /> : <Copy size={12} />}
              </button>
              <span className="sr-only" aria-live="polite">
                {copyState === "copied" ? "Copied" : copyState === "failed" ? "Copy failed" : ""}
              </span>
            </dd>
          </div>
        </dl>

        <div className="mt-auto grid grid-cols-3 gap-2 pt-1">
          <Button
            size="sm"
            className="h-[34px] justify-center px-2 text-[12.5px]"
            onClick={() => test.mutate()}
            disabled={test.isPending}
            busy={test.isPending}
          >
            <Play size={12} />
            {test.isPending ? "Testing…" : "Test"}
          </Button>
          {p.kind === "free" ? (
            <Link
              to="/models"
              className="inline-flex h-[34px] items-center justify-center gap-1.5 rounded-[10px] border border-line bg-panel text-[12.5px] font-medium text-fg transition-colors hover:border-line-2 hover:bg-panel-2"
            >
              <Boxes size={13} />
              Models
            </Link>
          ) : (
            <Link
              to="/accounts"
              className="inline-flex h-[34px] items-center justify-center gap-1.5 rounded-[10px] border border-line bg-panel text-[12.5px] font-medium text-fg transition-colors hover:border-line-2 hover:bg-panel-2"
            >
              <Users size={13} />
              Accounts
            </Link>
          )}
          <Button size="sm" className="h-[34px] justify-center px-2 text-[12.5px]" onClick={onConfigure}>
            <SlidersHorizontal size={12} />
            Configure
          </Button>
        </div>

        {(test.isError || autoAdToggle.isError || resumeError) && (
          <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-xs text-bad">
            {resumeError ?? errorText(test.error ?? autoAdToggle.error)}
          </p>
        )}
        {result && <TestPanel result={result} />}
      </article>
    </HoverCard>
  );
}

/** Full-width row card for custom openai-compat bridges (providers.png bottom row). */
export function CustomProviderRow({
  provider,
  accounts,
  now = Date.now(),
  externalTest,
  onConfigure,
  onDelete,
  onAddCustom,
  showAddButton = false,
  onReloginAccount,
  onResumeAccounts,
  resuming = false,
  resumeError = null,
}: ProviderCardProps & { onAddCustom: () => void; showAddButton?: boolean }) {
  const qc = useQueryClient();
  const [localTestRun, setLocalTestRun] = useState(0);
  const p = provider;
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
  const accountsDisabled = p.accounts_disabled ?? 0;
  const unexplainedBlocked = Math.max(0, (p.accounts_blocked ?? 0) - accountBlockedCount);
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

  const toggle = useMutation({
    mutationFn: (enabled: boolean) => api.providers.update(p.id, { enabled }),
    onSettled: () => qc.invalidateQueries({ queryKey: ["providers"] }),
  });
  const test = useMutation({
    mutationFn: () => api.providers.test(p.id),
    onSuccess: () => setLocalTestRun((externalTest?.run ?? 0) + 1),
  });
  const result =
    localTestRun > (externalTest?.run ?? 0)
      ? (test.data ?? null)
      : externalTest
        ? toTestResult(externalTest.item, providerTitle(p))
        : null;

  const unknownMode = p.unknown_models ?? (p.settings.unknown_models as string | undefined);
  const modeLabel = unknownMode === "strict" ? "Strict 404" : "Passthrough";
  const authLabel = p.auth === "none" ? "No auth" : p.auth === "header" ? "Custom header" : "Bearer key";

  return (
    <article className={`panel flex flex-col gap-3 px-4 py-3.5 sm:px-5 ${p.enabled ? "" : "opacity-65"}`}>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex min-w-0 items-center gap-3.5">
          <button
            type="button"
            onClick={onConfigure}
            aria-label={`Configure ${providerTitle(p)} avatar`}
            title={`Configure ${providerTitle(p)}`}
            className="shrink-0 rounded-xl transition-transform hover:scale-[1.03] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-lime"
          >
            <ProviderAvatar name={providerTitle(p)} kind={p.kind} profile={p.profile} size={36} />
          </button>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="truncate text-[14.5px] font-semibold text-fg">{providerTitle(p)}</h2>
              <span className="rounded-md border border-line-2 bg-panel-2 px-1.5 py-0.5 font-mono text-[11px] text-fg-3">
                {p.kind}
              </span>
              <Pill tone={HEALTH_TONE[p.health]}>
                {HEALTH_LABEL[p.health]} · {p.models} {p.models === 1 ? "model" : "models"}
              </Pill>
              {p.accounts_total > 0 && (
                <span className="text-xs text-fg-3 num">
                  {p.accounts_ready} of {p.accounts_total} ready
                  {accountsDisabled > 0 ? ` · ${accountsDisabled} disabled` : ""}
                </span>
              )}
            </div>
            <p className="mt-0.5 truncate font-mono text-xs text-fg-3 num">
              {p.id}/* → {p.base_url || p.endpoint} · {modeLabel} · {authLabel}
            </p>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <Toggle
            checked={p.enabled}
            onChange={(next) => toggle.mutate(next)}
            label={`${p.enabled ? "Disable" : "Enable"} ${providerTitle(p)}`}
            disabled={toggle.isPending}
          />
          <Button
            size="sm"
            className="h-[34px] px-3 text-[12.5px]"
            onClick={() => test.mutate()}
            disabled={test.isPending}
            busy={test.isPending}
          >
            <Play size={12} />
            {test.isPending ? "Testing…" : "Test"}
          </Button>
          <Button size="sm" className="h-[34px] px-3 text-[12.5px]" onClick={onConfigure}>
            Configure
          </Button>
          {onDelete && (
            <Button
              size="sm"
              variant="ghost"
              className="h-[34px] px-2 text-bad hover:text-bad"
              onClick={onDelete}
              aria-label={`Delete ${providerTitle(p)}`}
            >
              <Trash2 size={14} />
            </Button>
          )}
          {showAddButton && (
            <button
              type="button"
              onClick={onAddCustom}
              className="inline-flex h-[34px] items-center gap-1.5 rounded-[10px] border border-lime/35 bg-olive-tint px-3 text-[12.5px] font-semibold text-lime transition-colors hover:border-lime/55 hover:bg-lime/15"
            >
              <Plus size={13} />
              Custom bridge
            </button>
          )}
        </div>
      </div>

      {hasCallouts && (
        <ProviderCallouts
          p={p}
          firstExpired={firstExpired}
          expiredCount={expired.length}
          loginFlow={false}
          paused={paused}
          quarantined={quarantined}
          statusNotes={statusNotes}
          onlyModelCooling={onlyModelCooling}
          exhaustedCount={exhausted.length}
          unexplainedBlocked={unexplainedBlocked}
          onReloginAccount={onReloginAccount}
          onResumeAccounts={onResumeAccounts}
          resuming={resuming}
        />
      )}

      {(test.isError || resumeError) && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-xs text-bad">
          {resumeError ?? errorText(test.error)}
        </p>
      )}
      {result && <TestPanel result={result} />}
    </article>
  );
}

function ProviderCallouts({
  p,
  firstExpired,
  expiredCount,
  loginFlow,
  paused,
  quarantined,
  statusNotes,
  onlyModelCooling,
  exhaustedCount,
  unexplainedBlocked,
  onReloginAccount,
  onResumeAccounts,
  resuming,
}: {
  p: ProviderV3;
  firstExpired: Account | null;
  expiredCount: number;
  loginFlow: boolean;
  paused: Account[];
  quarantined: Account[];
  statusNotes: string[];
  onlyModelCooling: boolean;
  exhaustedCount: number;
  unexplainedBlocked: number;
  onReloginAccount?: (account: Account) => void;
  onResumeAccounts?: (accounts: Account[]) => void;
  resuming: boolean;
}) {
  return (
    <div className="flex flex-col gap-1.5">
      {firstExpired && (
        <div className="flex items-center justify-between gap-2 rounded-xl border border-bad/25 bg-bad/10 px-3 py-2 text-xs text-bad">
          <span className="min-w-0 leading-snug num">
            {expiredCount} expired ·{" "}
            {loginFlow ? (expiredCount === 1 ? "needs login" : "need login") : "update key"}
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
            {paused.length} paused{p.accounts_ready === 0 && expiredCount === 0 ? " · not serving" : ""}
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
              : p.accounts_ready === 0 && (exhaustedCount > 0 || unexplainedBlocked > 0)
                ? "border-bad/25 bg-bad/10 text-bad"
                : "border-warn/25 bg-warn/10 text-warn"
          }`}
        >
          {statusNotes.join(" · ")}
        </p>
      )}
    </div>
  );
}

function Stat({ label, value }: { label: string; value: string }) {
  return (
    <div className="min-w-0 rounded-[12px] border border-line/80 bg-panel-2 px-2.5 py-2">
      <p className="truncate text-[11px] text-fg-3">{label}</p>
      <p className="mt-1 truncate text-[15px] leading-none font-semibold text-fg num">{value}</p>
    </div>
  );
}
