import { QueryClient, QueryClientContext, useQuery } from "@tanstack/react-query";
import { useContext } from "react";
import type { Provider, ProviderProfile } from "./api";
import { providersQuery } from "./queries";

const FALLBACK_QC = new QueryClient();

export function findProviderProfile(
  providers: readonly Pick<Provider, "id" | "kind" | "profile">[] | undefined,
  idOrKind: string | null | undefined,
): ProviderProfile | null {
  if (!Array.isArray(providers) || !idOrKind) return null;
  const byId = providers.find((p) => p.id === idOrKind);
  if (byId) return byId.profile ?? null;
  const byKind = providers.find((p) => p.kind === idOrKind);
  return byKind?.profile ?? null;
}

/**
 * Reads the cached providers query once per component (never fetching per row) and returns a
 * lookup function for a provider's profile. Safe even in unit tests without a QueryClientProvider.
 */
export function useProviderProfiles(): (idOrKind: string | null | undefined) => ProviderProfile | null {
  const qc = useContext(QueryClientContext);
  const { data } = useQuery(
    {
      ...providersQuery,
      staleTime: 30_000,
      enabled: qc !== null,
    },
    qc ?? FALLBACK_QC,
  );
  return (idOrKind) => findProviderProfile(data, idOrKind);
}

/** Reads one provider's profile from the cached providers query. */
export function useProviderProfile(idOrKind: string | null | undefined): ProviderProfile | null {
  const qc = useContext(QueryClientContext);
  const { data } = useQuery(
    {
      ...providersQuery,
      staleTime: 30_000,
      enabled: qc !== null && Boolean(idOrKind),
      select: (list) => findProviderProfile(list, idOrKind),
    },
    qc ?? FALLBACK_QC,
  );
  return data ?? null;
}
