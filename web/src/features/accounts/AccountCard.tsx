import { AlertTriangle, Check, Clock, MoreHorizontal } from "lucide-react";
import type { Account, ProviderProfile } from "../../lib/api";
import {
  accountSecondary,
  accountTitle,
  kindLabel,
  quotaPercent,
  STATUS_LABEL,
  STATUS_TONE,
} from "../../lib/entities";
import { formatAgo } from "../../lib/format";
import {
  cooldownReasonText,
  hasActiveModelCooldown,
  isLoginFlowKind,
  statusReasonText,
} from "../../lib/providerHealth";
import { formatCountdown } from "../../lib/useNow";
import { HoverCard } from "../../ui/motion";
import { Pill } from "../../ui/Pill";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { Toggle } from "../../ui/Toggle";
import { forecastText, soonestEta } from "./forecast";

const DETAIL_KEYS: [string, string][] = [
  ["handle", "Handle"],
  ["tier", "Tier"],
  ["credits", "Credits"],
  ["in_flight", "In flight"],
];

function shortQuotaLabel(bucket: string, group?: string): string {
  const g = group?.trim().toLowerCase();
  if (g === "daily" || g === "day" || g === "24h") return "Day";
  if (g === "weekly" || g === "week" || g === "7d") return "Week";
  if (g === "hourly" || g === "hour" || g === "1h") return "Hour";
  if (g && g.length <= 7) return group ?? bucket;
  const b = bucket.trim().toLowerCase();
  if (b === "requests") return "Req";
  if (b === "tokens") return "Tokens";
  if (b === "credits") return "Credits";
  return bucket;
}

export function AccountCard({
  account,
  providerKind,
  providerProfile,
  selected,
  onSelect,
  onManage,
  onRelogin,
  onResume,
  resuming = false,
  onToggleAutoAd,
  togglingAutoAd = false,
  autoAdError = null,
  now,
}: {
  account: Account;
  providerKind?: string;
  providerProfile?: ProviderProfile | null;
  selected: boolean;
  onSelect: (next: boolean) => void;
  onManage: () => void;
  onRelogin?: () => void;
  onResume?: () => void;
  resuming?: boolean;
  onToggleAutoAd?: (next: boolean) => void;
  togglingAutoAd?: boolean;
  autoAdError?: string | null;
  now: number;
}) {
  const a = account;
  const kind = providerKind ?? a.provider;
  const status = a.status;
  const cooling = status === "cooling";
  const expired = status === "expired";
  const paused = status === "paused";
  const quarantined = status === "quarantined";
  const exhausted = status === "exhausted";
  const isDanger = expired || quarantined;
  const canRelogin = isLoginFlowKind(kind);
  const modelCooling = hasActiveModelCooldown(a, now);
  const hasActiveCooldown = typeof a.cooldown_until_ms === "number" && (a.cooldown_until_ms > now || cooling);
  const cooldownReason = a.cooldown_reason ? cooldownReasonText(a.cooldown_reason) : a.status_reason;
  const statusReason = a.status_reason ? statusReasonText(a.status_reason) : null;
  const coolingLabel = !modelCooling
    ? "Cooling"
    : a.cooldown_model
      ? `${a.cooldown_model} cooling`
      : "One model cooling";
  const resets = a.quota
    .map((q) => q.reset_at_ms)
    .filter((x): x is number => typeof x === "number" && x > now)
    .sort((x, y) => x - y)[0];
  const details: (readonly [string, string])[] = DETAIL_KEYS.map(([key, label]) => {
    const v = a.details[key];
    return typeof v === "string" || typeof v === "number" ? ([label, String(v)] as const) : null;
  }).filter((x): x is readonly [string, string] => x !== null);
  const tokenExpires = a.details.token_expires_ms;
  if (typeof tokenExpires === "number") {
    details.push(["Token expires", tokenExpires > now ? formatCountdown(tokenExpires, now) : "Expired"]);
  }
  const autoAd = Boolean(a.details.auto_ad);
  const isFreepi = a.provider === "freepi";
  const ccModelsCount =
    a.provider === "commandcode" && Array.isArray(a.details.models)
      ? a.details.models.filter((x): x is string => typeof x === "string" && x.trim().length > 0).length
      : null;
  const eta = soonestEta(a);
  const etaText = eta ? forecastText(eta.eta, now) : null;
  const urgentEta = etaText === "any minute" || Boolean(eta && eta.eta - now < 3_600_000);

  return (
    <HoverCard className="h-full">
      <article
        className={`panel flex h-full min-w-0 flex-col gap-3.5 rounded-[20px] p-4 transition-colors ${
          selected
            ? "border-lime bg-gradient-to-b from-lime/[0.06] to-panel"
            : isDanger
              ? "border-bad/40 bg-bad/[0.03] hover:border-bad/55"
              : "hover:border-line-2"
        }`}
      >
        <div className="flex items-center gap-3">
          <ProviderLogo kind={a.provider} name={accountTitle(a)} profile={providerProfile} size={36} />
          <div className="min-w-0 flex-1">
            <p className="truncate text-[14.5px] leading-tight font-semibold text-fg">{accountTitle(a)}</p>
            <p className="mt-0.5 truncate text-xs text-fg-3">{accountSecondary(a)}</p>
          </div>
          <div className="shrink-0 sm:hidden">
            <Pill tone={STATUS_TONE[status]}>{STATUS_LABEL[status]}</Pill>
          </div>
          <label className="relative grid size-11 shrink-0 cursor-pointer place-items-center sm:size-6">
            <input
              type="checkbox"
              checked={selected}
              onChange={(e) => onSelect(e.target.checked)}
              aria-label={`Select ${accountTitle(a)}`}
              className="peer absolute inset-0 cursor-pointer opacity-0"
            />
            <span
              aria-hidden
              className={`pointer-events-none grid size-[18px] place-items-center rounded-[5px] border transition-colors peer-focus-visible:outline-2 peer-focus-visible:outline-lime ${
                selected
                  ? "border-lime bg-lime text-ink"
                  : "border-[#3f3f46] bg-transparent hover:border-fg-3"
              }`}
            >
              {selected && <Check size={12} strokeWidth={3} />}
            </span>
          </label>
        </div>

        <div className="flex items-center justify-between gap-2.5">
          <p className="min-w-0 truncate text-[12px] text-fg-2 sm:text-[12.5px]">
            {kindLabel(a.provider)}
            {a.group ? ` · ${a.group}` : a.plan ? ` · ${a.plan}` : ""}
            {ccModelsCount !== null ? ` · ${ccModelsCount} ${ccModelsCount === 1 ? "model" : "models"}` : ""}
          </p>
          <div className="hidden shrink-0 items-center gap-1.5 sm:flex">
            {a.linked_to_agy && (
              <span
                title="Shared with the agy CLI on this Mac. The provider leaves it alone while agy runs."
                className="rounded-[7px] bg-raise px-1.5 py-0.5 text-[10px] font-semibold tracking-wide text-fg-2 uppercase"
              >
                agy
              </span>
            )}
            <Pill tone={STATUS_TONE[status]}>{STATUS_LABEL[status]}</Pill>
          </div>
        </div>

        {a.quota.length > 0 && (
          <div className="flex flex-col gap-2">
            {a.quota.slice(0, 3).map((q) => {
              const pct = expired ? null : quotaPercent(q.remaining, q.total);
              const fullLabel = q.group ? `${q.bucket} · ${q.group}` : q.bucket;
              const label = shortQuotaLabel(q.bucket, q.group);
              const barColor =
                pct !== null && pct <= 5 ? "bg-bad" : pct !== null && pct < 40 ? "bg-warn" : "bg-lime";
              return (
                <div key={`${q.bucket}:${q.group ?? ""}`} className="flex items-center gap-2.5">
                  <span className="w-11 shrink-0 truncate text-[11px] text-fg-3" title={fullLabel}>
                    {label}
                  </span>
                  <div
                    role="progressbar"
                    aria-label={`${fullLabel} quota`}
                    aria-valuenow={pct ?? undefined}
                    aria-valuemin={0}
                    aria-valuemax={100}
                    aria-valuetext={
                      expired
                        ? "Expired"
                        : q.total !== undefined
                          ? `${q.remaining} of ${q.total}`
                          : `${q.remaining} left`
                    }
                    className="h-1.5 flex-1 overflow-hidden rounded-full bg-line-2"
                  >
                    {!expired && (
                      <div
                        className={`h-full rounded-full transition-[width] duration-300 ${barColor}`}
                        style={{ width: pct === 0 ? "4px" : `${pct ?? 100}%` }}
                      />
                    )}
                  </div>
                  <span
                    className={`w-9 shrink-0 text-right text-xs font-semibold num ${
                      expired ? "text-fg-4" : pct !== null && pct <= 5 ? "text-bad" : "text-fg"
                    }`}
                  >
                    {expired ? "—" : pct === null ? String(q.remaining) : `${pct}%`}
                  </span>
                </div>
              );
            })}
            {eta && etaText && (
              <p
                className={`flex items-center gap-1.5 text-[11px] ${urgentEta ? "text-warn" : "text-fg-3"}`}
                title={`Projected from the last hour of use on ${eta.bucket}.`}
              >
                {urgentEta ? (
                  <Clock size={12} className="shrink-0" />
                ) : (
                  <AlertTriangle size={12} className="shrink-0" />
                )}
                Runs out ~{etaText}
              </p>
            )}
          </div>
        )}

        {isFreepi && (
          <div className="flex flex-col gap-2 rounded-xl bg-panel-2 px-3 py-2 text-[11px]">
            {details.length > 0 && (
              <dl className="grid grid-cols-2 gap-x-3 gap-y-1">
                {details.map(([label, value]) => (
                  <div key={label} className="flex min-w-0 justify-between gap-2">
                    <dt className="text-fg-3">{label}</dt>
                    <dd className="truncate font-medium num" title={value}>
                      {value}
                    </dd>
                  </div>
                ))}
              </dl>
            )}
            <div
              className={`flex items-center justify-between gap-2 ${details.length > 0 ? "border-t border-line pt-2" : ""}`}
            >
              <span className="text-xs font-medium text-fg-2">Report ads</span>
              <Toggle
                checked={autoAd}
                disabled={togglingAutoAd || !onToggleAutoAd}
                label={`Report ads for ${accountTitle(a)}`}
                onChange={(next) => onToggleAutoAd?.(next)}
              />
            </div>
            {autoAdError && (
              <p role="alert" className="text-[11px] text-bad">
                {autoAdError}
              </p>
            )}
          </div>
        )}

        <div className="mt-auto flex items-center gap-2 border-t border-line/60 pt-2.5 text-xs text-fg-3">
          <span className="line-clamp-2 min-w-0 flex-1 break-words">
            {hasActiveCooldown && a.cooldown_until_ms ? (
              <>
                {coolingLabel}{" "}
                <span className="num">
                  {a.cooldown_until_ms > now ? formatCountdown(a.cooldown_until_ms, now) : "0 s"}
                </span>
                {cooldownReason && (
                  <>
                    {" · "}
                    <span className="text-warn" title={a.cooldown_reason || cooldownReason}>
                      {cooldownReason}
                    </span>
                  </>
                )}
              </>
            ) : expired ? (
              <span className="text-bad" title={a.status_reason || undefined}>
                {statusReason ||
                  (canRelogin ? "Session expired · needs login" : "API key expired or rejected")}
              </span>
            ) : paused ? (
              <span title={a.status_reason || undefined}>
                {statusReason || "Paused · not serving requests"}
              </span>
            ) : quarantined ? (
              <span className="text-bad" title={a.status_reason || undefined}>
                {statusReason || "Quarantined · unlock to resume"}
              </span>
            ) : exhausted ? (
              resets ? (
                <>Exhausted · resets in {formatCountdown(resets, now)}</>
              ) : (
                <span className="text-bad" title={a.status_reason || undefined}>
                  {statusReason || "Quota exhausted"}
                </span>
              )
            ) : resets ? (
              <>
                Resets in {formatCountdown(resets, now)}
                {a.last_used_ms ? ` · ${formatAgo(a.last_used_ms)}` : ""}
              </>
            ) : statusReason ? (
              <span title={a.status_reason || undefined}>{statusReason}</span>
            ) : a.last_used_ms ? (
              <>Used {formatAgo(a.last_used_ms)}</>
            ) : (
              "No reset scheduled"
            )}
          </span>
          {expired && onRelogin && (
            <button
              type="button"
              onClick={onRelogin}
              className="inline-flex h-7 shrink-0 items-center rounded-[9px] bg-lime px-2.5 text-[11.5px] font-semibold text-ink transition-colors hover:bg-lime-hover"
            >
              {canRelogin ? "Re-login" : "Update key"}
            </button>
          )}
          {quarantined && onResume && (
            <button
              type="button"
              onClick={onResume}
              disabled={resuming}
              className="inline-flex h-7 shrink-0 items-center rounded-[9px] border border-bad/40 bg-bad/12 px-2.5 text-[11.5px] font-semibold text-bad transition-colors hover:bg-bad/20 disabled:opacity-50"
            >
              {resuming ? "Unlocking…" : "Unlock"}
            </button>
          )}
          {paused && onResume && (
            <button
              type="button"
              onClick={onResume}
              disabled={resuming}
              className="inline-flex h-7 shrink-0 items-center rounded-[9px] border border-line-3 bg-panel-2 px-2.5 text-[11.5px] font-semibold text-fg transition-colors hover:border-lime/50 hover:text-lime disabled:opacity-50"
            >
              {resuming ? "Resuming…" : "Resume"}
            </button>
          )}
          <button
            type="button"
            onClick={onManage}
            aria-label={`Actions for ${accountTitle(a)}`}
            className="grid size-7 shrink-0 place-items-center rounded-lg text-fg-3 hover:bg-panel-2 hover:text-fg"
          >
            <MoreHorizontal size={16} />
          </button>
        </div>
      </article>
    </HoverCard>
  );
}
