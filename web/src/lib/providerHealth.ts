import type { Account, AccountStatus, Health, Provider } from "./api";

const LOGIN_FLOW_PROVIDERS = new Set(["gemini", "antigravity", "freepi", "freecode"]);

/** True for providers whose accounts authenticate via OAuth, device-code, or browser sign-in. */
export function isLoginFlowProvider(provider: string): boolean {
  return LOGIN_FLOW_PROVIDERS.has(provider);
}

/**
 * Derives an account's real serving status at `now`.
 * Accounts reported as `active` in storage cannot serve if their token has expired
 * or if the router currently holds an active cooldown on them.
 */
export function effectiveAccountStatus(account: Account, now: number): AccountStatus {
  if (account.status !== "active") return account.status;
  const tokenExpires = account.details.token_expires_ms;
  if (typeof tokenExpires === "number" && tokenExpires <= now) {
    return "expired";
  }
  if (typeof account.cooldown_until_ms === "number" && account.cooldown_until_ms > now) {
    return "cooling";
  }
  return "active";
}

/** True only when an account can actually serve requests right now. */
export function canAccountServe(account: Account, now: number): boolean {
  return effectiveAccountStatus(account, now) === "active";
}

export interface DerivedProviderState {
  health: Health;
  accountsReady: number;
  accountsTotal: number;
  expired: Account[];
  paused: Account[];
  cooling: Account[];
  exhausted: Account[];
  degraded: Account[];
  quarantined: Account[];
  unknown: Account[];
  soonestCooldownMs: number | null;
}

type ProviderHealthInput = Pick<Provider, "id" | "health" | "accounts_ready" | "accounts_total"> & {
  enabled?: boolean;
};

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

/**
 * Computes provider health and ready/total counts from the live accounts list when available.
 * Falls back to the server summary for shared-account providers (like `free`) or while accounts load,
 * while never showing "healthy" when a provider is disabled or has 0 ready accounts out of a non-empty pool.
 */
export function deriveProviderState(
  provider: ProviderHealthInput,
  providerAccounts: readonly Account[] | undefined,
  now: number,
): DerivedProviderState {
  const enabled = provider.enabled ?? true;
  const expired: Account[] = [];
  const paused: Account[] = [];
  const cooling: Account[] = [];
  const exhausted: Account[] = [];
  const degraded: Account[] = [];
  const quarantined: Account[] = [];
  const unknown: Account[] = [];

  if (!providerAccounts || providerAccounts.length === 0) {
    const accountsTotal = provider.accounts_total;
    const accountsReady = Math.max(0, Math.min(provider.accounts_ready, accountsTotal));
    let health: Health;
    if (!enabled) {
      health = "down";
    } else if (accountsTotal === 0) {
      health = "idle";
    } else if (accountsReady === 0) {
      health = "down";
    } else if (accountsReady < accountsTotal) {
      health = "limited";
    } else {
      health = provider.health;
    }
    return {
      health,
      accountsReady,
      accountsTotal,
      expired,
      paused,
      cooling,
      exhausted,
      degraded,
      quarantined,
      unknown,
      soonestCooldownMs: null,
    };
  }

  let accountsReady = 0;
  let soonestCooldownMs: number | null = null;

  for (const account of providerAccounts) {
    const status = effectiveAccountStatus(account, now);
    if (status === "active") {
      accountsReady += 1;
      continue;
    }
    if (status === "expired") expired.push(account);
    else if (status === "paused") paused.push(account);
    else if (status === "cooling") {
      cooling.push(account);
      if (typeof account.cooldown_until_ms === "number" && account.cooldown_until_ms > now) {
        soonestCooldownMs =
          soonestCooldownMs === null
            ? account.cooldown_until_ms
            : Math.min(soonestCooldownMs, account.cooldown_until_ms);
      }
    } else if (status === "exhausted") exhausted.push(account);
    else if (status === "degraded") degraded.push(account);
    else if (status === "quarantined") quarantined.push(account);
    else unknown.push(account);
  }

  const accountsTotal = providerAccounts.length;
  let health: Health;
  if (!enabled) {
    health = "down";
  } else if (accountsReady === 0) {
    health = "down";
  } else if (accountsReady < accountsTotal) {
    health = "limited";
  } else {
    health = "healthy";
  }

  return {
    health,
    accountsReady,
    accountsTotal,
    expired,
    paused,
    cooling,
    exhausted,
    degraded,
    quarantined,
    unknown,
    soonestCooldownMs,
  };
}
