import { queryOptions } from "@tanstack/react-query";
import { type Combo, type NewCombo, request } from "../../lib/api";

export type StepOverClass = "quota" | "rate_limit" | "capacity" | "server_error";
export type PolicyFailoverClass = StepOverClass | "auth";

export const STEP_OVER_OPTIONS: { id: StepOverClass; label: string }[] = [
  { id: "quota", label: "429 Quota" },
  { id: "rate_limit", label: "Rate limit" },
  { id: "capacity", label: "Capacity" },
  { id: "server_error", label: "5xx Upstream" },
];

export const POLICY_FAILOVER_OPTIONS: { id: PolicyFailoverClass; label: string }[] = [
  ...STEP_OVER_OPTIONS,
  { id: "auth", label: "Auth / Banned" },
];

export const DEFAULT_STEP_OVER: StepOverClass[] = ["quota", "rate_limit", "capacity", "server_error"];

export interface ComboLastStepOver {
  ts_ms: number;
  from: string;
  to: string;
  code: string;
}

export interface ComboStats {
  requests_24h: number;
  success_rate: number | null;
  clients: number;
  last_step_over: ComboLastStepOver | null;
}

export interface ComboV3 extends Combo {
  step_over?: StepOverClass[];
  stats?: ComboStats;
  used_by?: string[];
}

export interface NewComboV3 extends NewCombo {
  step_over?: StepOverClass[];
}

export interface FailoverPolicy {
  max_attempts: number;
  failover_on: PolicyFailoverClass[];
  first_token_only: boolean;
}

export const routingApi = {
  listCombos: () => request<ComboV3[]>("GET", "/api/admin/combos"),
  putCombo: (name: string, body: NewComboV3) =>
    request<ComboV3>("PUT", `/api/admin/combos/${encodeURIComponent(name)}`, body),
  getPolicy: () => request<FailoverPolicy>("GET", "/api/admin/routing/policy"),
  putPolicy: (body: { max_attempts: number; failover_on: PolicyFailoverClass[] }) =>
    request<FailoverPolicy>("PUT", "/api/admin/routing/policy", body),
};

export const routingPolicyQuery = queryOptions({
  queryKey: ["routing-policy"],
  queryFn: routingApi.getPolicy,
  retry: false,
  staleTime: 30_000,
});
