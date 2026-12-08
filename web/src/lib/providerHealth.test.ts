import { describe, expect, it } from "vitest";
import type { Account, Provider } from "./api";
import {
  canAccountServe,
  deriveProviderState,
  effectiveAccountStatus,
  isLoginFlowProvider,
} from "./providerHealth";

const NOW = 1_750_000_000_000;

function makeProvider(overrides: Partial<Provider> & { id: string }): Provider {
  return {
    kind: overrides.id,
    display: overrides.id,
    enabled: true,
    health: "healthy",
    accounts_ready: 1,
    accounts_total: 1,
    models: 4,
    endpoint: `/p/${overrides.id}/v1`,
    strategy: "rotate",
    gates: { rpm: 0, concurrency: 2, queue_wait_ms: 30_000, min_interval_ms: 0 },
    settings: {},
    removable: false,
    stats_24h: { requests: 0, errors: 0, success_rate: null, ttft_p50_ms: null },
    ...overrides,
  };
}

function makeAccount(overrides: Partial<Account> & { id: string; provider: string }): Account {
  return {
    name: overrides.id,
    label: "",
    group: "",
    plan: "",
    priority: 0,
    status: "active",
    status_reason: "",
    quota: [],
    details: {},
    proxy_url_set: false,
    secret_hint: "1234",
    created_at_ms: NOW - 86_400_000,
    ...overrides,
  };
}

describe("effectiveAccountStatus & canAccountServe", () => {
  it("treats only active accounts without active cooldown or expired token as ready", () => {
    const active = makeAccount({ id: "a1", provider: "freecode", status: "active" });
    expect(effectiveAccountStatus(active, NOW)).toBe("active");
    expect(canAccountServe(active, NOW)).toBe(true);

    const expiredCooldown = makeAccount({
      id: "a2",
      provider: "freecode",
      status: "active",
      cooldown_until_ms: NOW - 1000,
    });
    expect(effectiveAccountStatus(expiredCooldown, NOW)).toBe("active");
    expect(canAccountServe(expiredCooldown, NOW)).toBe(true);

    const futureToken = makeAccount({
      id: "a3",
      provider: "freepi",
      status: "active",
      details: { token_expires_ms: NOW + 60_000 },
    });
    expect(effectiveAccountStatus(futureToken, NOW)).toBe("active");
    expect(canAccountServe(futureToken, NOW)).toBe(true);
  });

  it("downgrades active accounts whose token_expires_ms has passed to expired", () => {
    const staleToken = makeAccount({
      id: "fp1",
      provider: "freepi",
      status: "active",
      details: { token_expires_ms: NOW - 5_000 },
    });
    expect(effectiveAccountStatus(staleToken, NOW)).toBe("expired");
    expect(canAccountServe(staleToken, NOW)).toBe(false);
  });

  it("downgrades active accounts with an active cooldown_until_ms to cooling", () => {
    const cooling = makeAccount({
      id: "g1",
      provider: "gemini",
      status: "active",
      cooldown_until_ms: NOW + 45_000,
      cooldown_reason: "rate_limited",
    });
    expect(effectiveAccountStatus(cooling, NOW)).toBe("cooling");
    expect(canAccountServe(cooling, NOW)).toBe(false);
  });

  it("never marks expired, paused, cooling, exhausted, degraded, quarantined, or unknown accounts as ready", () => {
    for (const status of [
      "expired",
      "paused",
      "cooling",
      "exhausted",
      "degraded",
      "quarantined",
      "unknown",
    ] as const) {
      const acc = makeAccount({ id: `acc-${status}`, provider: "freecode", status });
      expect(effectiveAccountStatus(acc, NOW)).toBe(status);
      expect(canAccountServe(acc, NOW)).toBe(false);
    }
  });
});

describe("isLoginFlowProvider", () => {
  it("matches only providers with an interactive login flow", () => {
    expect(isLoginFlowProvider("gemini")).toBe(true);
    expect(isLoginFlowProvider("antigravity")).toBe(true);
    expect(isLoginFlowProvider("freepi")).toBe(true);
    expect(isLoginFlowProvider("freecode")).toBe(true);
    expect(isLoginFlowProvider("commandcode")).toBe(false);
    expect(isLoginFlowProvider("free")).toBe(false);
    expect(isLoginFlowProvider("custom-openai")).toBe(false);
  });
});

describe("deriveProviderState", () => {
  it("marks FreeCode down with 0 of 1 ready when its sole account is expired, even if /providers claims healthy", () => {
    const freecode = makeProvider({
      id: "freecode",
      display: "FreeCode",
      enabled: true,
      health: "healthy",
      accounts_ready: 1,
      accounts_total: 1,
    });
    const expired = makeAccount({
      id: "acc-fc-1",
      provider: "freecode",
      name: "fc-main",
      status: "expired",
      status_reason: "no_active_account",
    });

    const state = deriveProviderState(freecode, [expired], NOW);
    expect(state.health).toBe("down");
    expect(state.accountsReady).toBe(0);
    expect(state.accountsTotal).toBe(1);
    expect(state.expired).toEqual([expired]);
    expect(state.paused).toEqual([]);
  });

  it("marks a provider down when its only account is paused or actively cooling", () => {
    const provider = makeProvider({
      id: "gemini",
      enabled: true,
      health: "healthy",
      accounts_ready: 1,
      accounts_total: 1,
    });
    const paused = makeAccount({ id: "g-paused", provider: "gemini", status: "paused" });
    const pausedState = deriveProviderState(provider, [paused], NOW);
    expect(pausedState.health).toBe("down");
    expect(pausedState.accountsReady).toBe(0);
    expect(pausedState.accountsTotal).toBe(1);
    expect(pausedState.paused).toEqual([paused]);

    const cooling = makeAccount({
      id: "g-cool",
      provider: "gemini",
      status: "active",
      cooldown_until_ms: NOW + 60_000,
      cooldown_reason: "rate_limited",
    });
    const coolingState = deriveProviderState(provider, [cooling], NOW);
    expect(coolingState.health).toBe("down");
    expect(coolingState.accountsReady).toBe(0);
    expect(coolingState.cooling).toEqual([cooling]);
    expect(coolingState.soonestCooldownMs).toBe(NOW + 60_000);
  });

  it("marks a provider limited when some accounts can serve and others are expired, paused, or cooling", () => {
    const provider = makeProvider({
      id: "freecode",
      enabled: true,
      health: "healthy",
      accounts_ready: 2,
      accounts_total: 2,
    });
    const active = makeAccount({ id: "fc-1", provider: "freecode", status: "active" });
    const expired = makeAccount({ id: "fc-2", provider: "freecode", status: "expired" });
    const paused = makeAccount({ id: "fc-3", provider: "freecode", status: "paused" });

    const state = deriveProviderState(provider, [active, expired, paused], NOW);
    expect(state.health).toBe("limited");
    expect(state.accountsReady).toBe(1);
    expect(state.accountsTotal).toBe(3);
    expect(state.expired).toEqual([expired]);
    expect(state.paused).toEqual([paused]);
  });

  it("preserves shared-account providers (free lane) and idle providers (commandcode with 0 accounts)", () => {
    const free = makeProvider({
      id: "free",
      display: "Free lane",
      enabled: true,
      health: "healthy",
      accounts_ready: 1,
      accounts_total: 1,
      models: 14,
    });
    const freeState = deriveProviderState(free, [], NOW);
    expect(freeState.health).toBe("healthy");
    expect(freeState.accountsReady).toBe(1);
    expect(freeState.accountsTotal).toBe(1);

    const cc = makeProvider({
      id: "commandcode",
      display: "Command Code",
      enabled: true,
      health: "idle",
      accounts_ready: 0,
      accounts_total: 0,
      models: 0,
    });
    const ccState = deriveProviderState(cc, [], NOW);
    expect(ccState.health).toBe("idle");
    expect(ccState.accountsReady).toBe(0);
    expect(ccState.accountsTotal).toBe(0);
  });

  it("marks a disabled provider down even when its accounts are active, and never reports healthy with 0 ready before accounts load", () => {
    const disabled = makeProvider({ id: "gemini", enabled: false, health: "down" });
    const active = makeAccount({ id: "g1", provider: "gemini", status: "active" });
    const disabledState = deriveProviderState(disabled, [active], NOW);
    expect(disabledState.health).toBe("down");
    expect(disabledState.accountsReady).toBe(1);
    expect(disabledState.accountsTotal).toBe(1);

    const contradictory = makeProvider({
      id: "freecode",
      enabled: true,
      health: "healthy",
      accounts_ready: 0,
      accounts_total: 1,
    });
    const fallbackState = deriveProviderState(contradictory, undefined, NOW);
    expect(fallbackState.health).toBe("down");
    expect(fallbackState.accountsReady).toBe(0);
    expect(fallbackState.accountsTotal).toBe(1);
  });
});
