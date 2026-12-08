import { describe, expect, it } from "vitest";
import type { Account, Provider } from "./api";
import {
  cooldownReasonText,
  groupAccountsByProvider,
  hasActiveModelCooldown,
  isLoginFlowKind,
  providerKindFor,
  summarizeProviderAccounts,
} from "./providerHealth";

const NOW = 1_750_000_000_000;

function makeProvider(overrides: Partial<Provider> & { id: string }): Provider {
  return {
    kind: overrides.id,
    display: overrides.id,
    enabled: true,
    health: "healthy",
    accounts_ready: 1,
    accounts_blocked: 0,
    accounts_disabled: 0,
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

describe("isLoginFlowKind & providerKindFor", () => {
  it("recognizes login-flow provider kinds only", () => {
    expect(isLoginFlowKind("gemini")).toBe(true);
    expect(isLoginFlowKind("antigravity")).toBe(true);
    expect(isLoginFlowKind("freepi")).toBe(true);
    expect(isLoginFlowKind("freecode")).toBe(true);
    expect(isLoginFlowKind("commandcode")).toBe(false);
    expect(isLoginFlowKind("free")).toBe(false);
    expect(isLoginFlowKind("openai-compat")).toBe(false);
    expect(isLoginFlowKind(undefined)).toBe(false);
  });

  it("maps account provider id to provider kind via the providers list so openai-compat instances never look like login flows", () => {
    const providers = [
      makeProvider({ id: "freecode", kind: "openai-compat", display: "Custom FC", removable: true }),
      makeProvider({ id: "gemini", kind: "gemini", display: "Gemini" }),
      makeProvider({ id: "commandcode", kind: "commandcode", display: "Command Code" }),
    ];

    expect(providerKindFor("freecode", providers)).toBe("openai-compat");
    expect(isLoginFlowKind(providerKindFor("freecode", providers))).toBe(false);
    expect(providerKindFor("gemini", providers)).toBe("gemini");
    expect(isLoginFlowKind(providerKindFor("gemini", providers))).toBe(true);
    expect(providerKindFor("commandcode", providers)).toBe("commandcode");
    expect(providerKindFor("missing", providers)).toBeUndefined();
  });
});

describe("hasActiveModelCooldown & summarizeProviderAccounts", () => {
  it("treats active accounts with cooldown_until_ms > now as informational modelCooling, never expired or blocked", () => {
    const coolingModel = makeAccount({
      id: "fp-cool",
      provider: "freepi",
      status: "active",
      cooldown_until_ms: NOW + 45_000,
      cooldown_reason: "model_at_capacity",
    });
    const staleCooldown = makeAccount({
      id: "fp-ok",
      provider: "freepi",
      status: "active",
      cooldown_until_ms: NOW - 1_000,
      cooldown_reason: "rate_limited",
    });

    expect(hasActiveModelCooldown(coolingModel, NOW)).toBe(true);
    expect(hasActiveModelCooldown(staleCooldown, NOW)).toBe(false);

    const summary = summarizeProviderAccounts([coolingModel, staleCooldown], NOW);
    expect(summary.modelCooling).toEqual([coolingModel]);
    expect(summary.cooling).toEqual([]);
    expect(summary.expired).toEqual([]);
    expect(summary.paused).toEqual([]);
    expect(summary.accountBlockedCount).toBe(0);
  });

  it("groups expired, paused, quarantined, exhausted, cooling, degraded, and unknown accounts independently", () => {
    const expired = makeAccount({ id: "a1", provider: "freecode", status: "expired" });
    const paused = makeAccount({ id: "a2", provider: "freecode", status: "paused" });
    const quarantined = makeAccount({ id: "a3", provider: "freecode", status: "quarantined" });
    const exhausted = makeAccount({ id: "a4", provider: "freecode", status: "exhausted" });
    const cooling = makeAccount({ id: "a5", provider: "freecode", status: "cooling" });
    const degraded = makeAccount({ id: "a6", provider: "freecode", status: "degraded" });
    const active = makeAccount({ id: "a7", provider: "freecode", status: "active" });

    const summary = summarizeProviderAccounts(
      [expired, paused, quarantined, exhausted, cooling, degraded, active],
      NOW,
    );
    expect(summary.expired).toEqual([expired]);
    expect(summary.paused).toEqual([paused]);
    expect(summary.quarantined).toEqual([quarantined]);
    expect(summary.exhausted).toEqual([exhausted]);
    expect(summary.cooling).toEqual([cooling]);
    expect(summary.degraded).toEqual([degraded]);
    expect(summary.modelCooling).toEqual([]);
    expect(summary.accountBlockedCount).toBe(6);
  });

  it("groups accounts by provider id", () => {
    const a1 = makeAccount({ id: "a1", provider: "freecode" });
    const a2 = makeAccount({ id: "a2", provider: "gemini" });
    const grouped = groupAccountsByProvider([a1, a2]);
    expect(grouped?.get("freecode")).toEqual([a1]);
    expect(grouped?.get("gemini")).toEqual([a2]);
    expect(groupAccountsByProvider(undefined)).toBeNull();
  });
});

describe("cooldownReasonText", () => {
  it("reads upstream cooldown codes as words", () => {
    expect(cooldownReasonText("model_requires_credits")).toBe("needs credits");
    expect(cooldownReasonText("rate_limited")).toBe("rate limited");
    expect(cooldownReasonText("api_error")).toBe("upstream error");
    expect(cooldownReasonText("daily_cap")).toBe("daily cap reached");
  });

  it("falls back to the code with spaces for one it does not know", () => {
    expect(cooldownReasonText("some_new_code")).toBe("some new code");
  });
});
