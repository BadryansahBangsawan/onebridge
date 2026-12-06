import { queryOptions } from "@tanstack/react-query";
import { api } from "./api";

export const capabilitiesQuery = queryOptions({
  queryKey: ["capabilities"],
  queryFn: api.capabilities,
  staleTime: 60_000,
});

export const keysQuery = queryOptions({ queryKey: ["keys"], queryFn: api.keys.list });

export const providersQuery = queryOptions({ queryKey: ["providers"], queryFn: api.providers.list });

export const accountsQuery = queryOptions({ queryKey: ["accounts"], queryFn: () => api.accounts.list() });

export const modelsQuery = queryOptions({ queryKey: ["models"], queryFn: () => api.models.list() });

/** One in-flight login attempt; refetches at the server's interval and immediately on login.state. */
export function loginPollQuery(id: string, intervalMs: number) {
  return queryOptions({
    queryKey: ["login", id],
    queryFn: () => api.loginFlows.poll(id),
    refetchInterval: (q) => {
      const state = q.state.data?.state;
      return state === "pending" ? intervalMs : false;
    },
    // A login attempt is server state that changes without user input; always read it fresh.
    staleTime: 0,
    retry: false,
  });
}
