import { queryOptions } from "@tanstack/react-query";
import type { TelegramSettingsWithQuota } from "../../lib/adminExtras";
import { ApiError, api, type BenchSettings, request } from "../../lib/api";

export interface DoctorCheckItem {
  name: string;
  ok: boolean;
  detail: string;
}

export interface DoctorResponse {
  checks: DoctorCheckItem[];
}

export type RouteKind = "direct" | "tunnel" | "proxy";
export type RouteStatus = "ok" | "down" | "unknown";

export interface RouteUsage {
  provider: string;
  accounts: number;
}

export interface EgressRoute {
  id: string;
  name: string;
  kind: RouteKind;
  status: RouteStatus;
  exit_ip_hint: string | null;
  handshake_ms: number | null;
  checked_at: number | null;
  error: string | null;
  proxy_url_hint: string | null;
  used_by: RouteUsage[];
}

export interface RouteAssignmentOverride {
  account_id: string;
  route: string;
}

export interface RouteAssignment {
  provider: string;
  route: string;
  source: "setting" | "env";
  overrides: RouteAssignmentOverride[];
}

export type TunnelMode = "share" | "use";
export type TunnelState = "off" | "connecting" | "connected" | "error";

export interface DeviceTunnel {
  id: string;
  mode: TunnelMode;
  enabled: boolean;
  ssh_host: string;
  remote_port: number | null;
  local_port: number | null;
  state: TunnelState;
  since: number | null;
  last_drop: number | null;
  rtt_ms: number | null;
  error: string | null;
  route_id: string | null;
}

export interface TunnelUpdateBody {
  enabled: boolean;
  ssh_host: string;
  remote_port?: number | null;
  local_port?: number | null;
}

export type TelegramEventKey = "quota_low" | "provider_down" | "pool_eta" | "new_models" | "backup_failed";

export type TelegramEvents = Record<TelegramEventKey, boolean>;

export interface TelegramSettingsV2 extends TelegramSettingsWithQuota {
  events?: Partial<TelegramEvents>;
}

export interface BenchSettingsV2 extends BenchSettings {
  enabled?: boolean;
}

const enc = encodeURIComponent;

export const settingsApi = {
  /** Calls POST /api/admin/doctor; gracefully falls back to GET /api/admin/system on older servers. */
  runDoctor: async (): Promise<DoctorResponse> => {
    try {
      return await request<DoctorResponse>("POST", "/api/admin/doctor");
    } catch (err) {
      if (err instanceof ApiError && (err.status === 404 || err.status === 405)) {
        const sys = await api.system();
        return {
          checks: sys.doctor.map((c) => ({ name: c.check, ok: c.ok, detail: c.detail })),
        };
      }
      throw err;
    }
  },
  routes: {
    list: () => request<EgressRoute[]>("GET", "/api/admin/egress/routes"),
    create: (body: { name: string; proxy_url: string }) =>
      request<EgressRoute>("POST", "/api/admin/egress/routes", body),
    update: (id: string, body: { name?: string; proxy_url?: string }) =>
      request<EgressRoute>("PATCH", `/api/admin/egress/routes/${enc(id)}`, body),
    remove: (id: string) => request<void>("DELETE", `/api/admin/egress/routes/${enc(id)}`),
    test: (id: string) => request<EgressRoute>("POST", `/api/admin/egress/routes/${enc(id)}/test`),
  },
  assignments: {
    list: () => request<RouteAssignment[]>("GET", "/api/admin/egress/assignments"),
    set: (provider: string, route: string) =>
      request<RouteAssignment>("PUT", `/api/admin/egress/assignments/${enc(provider)}`, { route }),
  },
  tunnels: {
    list: () => request<DeviceTunnel[]>("GET", "/api/admin/egress/tunnels"),
    update: (id: string, body: TunnelUpdateBody) =>
      request<DeviceTunnel>("PUT", `/api/admin/egress/tunnels/${enc(id)}`, body),
  },
};

export const egressRoutesQuery = queryOptions({
  queryKey: ["egress", "routes"],
  queryFn: settingsApi.routes.list,
  staleTime: 15_000,
});

export const egressAssignmentsQuery = queryOptions({
  queryKey: ["egress", "assignments"],
  queryFn: settingsApi.assignments.list,
  staleTime: 15_000,
});

export const egressTunnelsQuery = queryOptions({
  queryKey: ["egress", "tunnels"],
  queryFn: settingsApi.tunnels.list,
  staleTime: 10_000,
});
