import type { Account, Provider } from "./api";

const LOGIN_FLOW_KINDS = new Set(["gemini", "antigravity", "freepi"]);

/** True for provider kinds that authenticate via OAuth, device-code, or browser sign-in. */
export function isLoginFlowKind(kind: string | undefined): boolean {
  return Boolean(kind && LOGIN_FLOW_KINDS.has(kind));
}

/** Resolves an account's provider id to its provider kind using the server's providers list. */
export function providerKindFor(
  providerId: string,
  providers: readonly Pick<Provider, "id" | "kind">[] | undefined,
): string | undefined {
  return providers?.find((p) => p.id === providerId)?.kind;
}

/**
 * True when an active account has a per-model cooldown still in effect.
 * Informational only: per-model cooldowns leave the account ready for other models.
 */
export function hasActiveModelCooldown(account: Account, now: number): boolean {
  return (
    account.status === "active" &&
    typeof account.cooldown_until_ms === "number" &&
    account.cooldown_until_ms > now
  );
}

const COOLDOWN_REASON: Record<string, string> = {
  plan_not_supported: "This plan works only inside Command Code. Needs GOAT or above.",
  model_requires_credits: "needs credits",
  insufficient_credits: "needs credits",
  paid_model_auth_required: "needs credits",
  rate_limited: "rate limited",
  rate_limit_error: "rate limited",
  daily_cap: "daily cap reached",
  hourly_cap: "hourly cap reached",
  hourly_ceiling: "hourly cap reached",
  quota_exhausted: "out of quota",
  insufficient_quota: "out of quota",
  api_error: "upstream error",
  upstream_error: "upstream error",
  upstream_error_reply: "upstream error",
  upstream_transport_error: "upstream not answering",
  upstream_first_byte_timeout: "upstream not answering",
  header_timeout: "upstream not answering",
  upstream_empty_stream: "empty reply",
  malformed_response: "unreadable reply",
  upstream_parse_error: "unreadable reply",
  model_at_capacity: "model at capacity",
};

/** The upstream code that opened a cooldown, in words for the account card. */
export function cooldownReasonText(code: string): string {
  return COOLDOWN_REASON[code] ?? code.replace(/_/g, " ");
}

const CODE_LIKE = /^[a-z0-9]+(?:_[a-z0-9]+)+$/;

/** A stored account status reason: a code is said in words, free text stays as written. */
export function statusReasonText(reason: string): string {
  return CODE_LIKE.test(reason) ? cooldownReasonText(reason) : reason;
}

/** Groups accounts by provider id, returning `null` while accounts have not loaded yet. */
export function groupAccountsByProvider(
  accounts: readonly Account[] | undefined,
): Map<string, Account[]> | null {
  if (!accounts) return null;
  const map = new Map<string, Account[]>();
  for (const acc of accounts) {
    const bucket = map.get(acc.provider);
    if (bucket) bucket.push(acc);
    else map.set(acc.provider, [acc]);
  }
  return map;
}

export interface ProviderAccountSummary {
  expired: Account[];
  paused: Account[];
  quarantined: Account[];
  exhausted: Account[];
  cooling: Account[];
  degraded: Account[];
  unknown: Account[];
  /** Active accounts currently holding a per-model cooldown (informational, does not lower readiness). */
  modelCooling: Account[];
  /** Number of accounts already explained by a non-active status. */
  accountBlockedCount: number;
}

/** Groups a provider's accounts for actionable UI callouts without re-deriving server readiness. */
export function summarizeProviderAccounts(accounts: readonly Account[], now: number): ProviderAccountSummary {
  const expired: Account[] = [];
  const paused: Account[] = [];
  const quarantined: Account[] = [];
  const exhausted: Account[] = [];
  const cooling: Account[] = [];
  const degraded: Account[] = [];
  const unknown: Account[] = [];
  const modelCooling: Account[] = [];

  for (const account of accounts) {
    switch (account.status) {
      case "active":
        if (hasActiveModelCooldown(account, now)) modelCooling.push(account);
        break;
      case "expired":
        expired.push(account);
        break;
      case "paused":
        paused.push(account);
        break;
      case "quarantined":
        quarantined.push(account);
        break;
      case "exhausted":
        exhausted.push(account);
        break;
      case "cooling":
        cooling.push(account);
        break;
      case "degraded":
        degraded.push(account);
        break;
      case "unknown":
        unknown.push(account);
        break;
    }
  }

  const accountBlockedCount =
    expired.length +
    paused.length +
    quarantined.length +
    exhausted.length +
    cooling.length +
    degraded.length +
    unknown.length;

  return {
    expired,
    paused,
    quarantined,
    exhausted,
    cooling,
    degraded,
    unknown,
    modelCooling,
    accountBlockedCount,
  };
}
