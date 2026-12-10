import { queryOptions } from "@tanstack/react-query";
import {
  ApiError,
  api,
  type PromptTargetKind,
  type RequestFilters,
  type SettingsKey,
  type SettingsMap,
} from "./api";

/** Always reads the local host's capabilities so auth and shell boot never depend on a peer. */
export const capabilitiesQuery = queryOptions({
  queryKey: ["capabilities"],
  queryFn: api.localCapabilities,
  staleTime: 60_000,
});

/** Reads a peer's capabilities through the proxy; fails fast when the peer is unreachable. */
export function peerCapabilitiesQuery(peerId: string) {
  return queryOptions({
    queryKey: ["peer-capabilities", peerId],
    queryFn: () => api.peerCapabilities(peerId),
    staleTime: 30_000,
    retry: false,
  });
}

export const keysQuery = queryOptions({ queryKey: ["keys"], queryFn: api.keys.list });

export const providersQuery = queryOptions({ queryKey: ["providers"], queryFn: api.providers.list });

export const accountsQuery = queryOptions({ queryKey: ["accounts"], queryFn: () => api.accounts.list() });

export const egressRoutesQuery = queryOptions({
  queryKey: ["egress-routes"],
  queryFn: api.egress.routes,
  staleTime: 30_000,
});

export const modelsQuery = queryOptions({ queryKey: ["models"], queryFn: () => api.models.list() });

/** One in-flight login attempt; refetches at the server's interval and immediately on login.state. */
export function loginPollQuery(id: string, intervalMs: number) {
  const safeInterval = Number.isFinite(intervalMs) && intervalMs > 0 ? Math.max(500, intervalMs) : 2000;
  return queryOptions({
    queryKey: ["login", id],
    queryFn: () => api.loginFlows.poll(id),
    refetchInterval: (q) => {
      if (q.state.error instanceof ApiError && q.state.error.status === 404) return false;
      const state = q.state.data?.state;
      return state === undefined || state === "pending" ? safeInterval : false;
    },
    // A login attempt is server state that changes without user input; always read it fresh.
    staleTime: 0,
    retry: false,
  });
}

export const overviewQuery = queryOptions({
  queryKey: ["overview"],
  queryFn: api.overview,
  staleTime: 5_000,
  refetchInterval: 15_000,
});

export function usageQuery(days: 7 | 30 | 112, provider?: string) {
  return queryOptions({
    queryKey: ["usage", days, provider ?? ""],
    queryFn: () => api.usage(days, provider),
    staleTime: 30_000,
  });
}

export const combosQuery = queryOptions({ queryKey: ["combos"], queryFn: api.combos.list });

export const aliasesQuery = queryOptions({ queryKey: ["aliases"], queryFn: api.aliases.list });

/** Prompts for one target (the model panel) or the whole list (the Models tab). */
export function systemPromptsQuery(filters: { target_kind?: PromptTargetKind; target?: string } = {}) {
  return queryOptions({
    queryKey: ["system-prompts", filters.target_kind ?? "", filters.target ?? ""],
    queryFn: () => api.systemPrompts.list(filters),
  });
}

export function settingQuery<K extends SettingsKey>(key: K) {
  return queryOptions({
    queryKey: ["settings", key],
    queryFn: () => api.settings.get(key) as Promise<SettingsMap[K]>,
  });
}

export const systemQuery = queryOptions({ queryKey: ["system"], queryFn: api.system });

export const updateQuery = queryOptions({
  queryKey: ["update"],
  queryFn: () => api.update.get(),
  staleTime: 60_000,
});

export const autoProfilesQuery = queryOptions({
  queryKey: ["auto-profiles"],
  queryFn: api.autoProfiles.list,
});

/** Bench runs, optionally narrowed to one model id. */
export function benchQuery(model?: string) {
  return queryOptions({
    queryKey: ["bench", model ?? ""],
    queryFn: () => api.bench.list(model),
    staleTime: 10_000,
  });
}

export const peersQuery = queryOptions({
  queryKey: ["peers"],
  queryFn: api.peers.list,
  // Peer reachability is server state that goes stale without user input.
  staleTime: 10_000,
  refetchInterval: 30_000,
});

/** One page of the request log; the Logs page keeps the pages in an infinite query. */
export function requestsQuery(filters: RequestFilters) {
  return queryOptions({
    queryKey: ["requests", filters],
    queryFn: () => api.requests.list(filters),
    staleTime: 5_000,
  });
}

/** Last-30-day accounts, keys and error codes for the Logs filter dropdowns. */
export const requestFacetsQuery = queryOptions({
  queryKey: ["request-facets"],
  queryFn: api.requests.facets,
  staleTime: 30_000,
});
