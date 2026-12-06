import type { Account, AccountStatus } from "../../lib/api";

export type SortKey = "priority" | "name" | "recent" | "status";

export interface AccountView {
  search: string;
  provider: string;
  status: "" | AccountStatus;
  sort: SortKey;
}

export const EMPTY_VIEW: AccountView = { search: "", provider: "", status: "", sort: "priority" };

const STATUS_ORDER: Record<AccountStatus, number> = {
  active: 0,
  cooling: 1,
  degraded: 2,
  exhausted: 3,
  expired: 4,
  quarantined: 5,
  paused: 6,
  unknown: 7,
};

function searchable(a: Account): string {
  const details = Object.values(a.details)
    .filter((v) => typeof v === "string" || typeof v === "number")
    .map(String);
  return [a.name, a.label, a.group, a.plan, a.secret_hint, a.provider, ...details].join(" ").toLowerCase();
}

export function filterAccounts(accounts: Account[], view: AccountView): Account[] {
  const q = view.search.trim().toLowerCase();
  const out = accounts.filter(
    (a) =>
      (!view.provider || a.provider === view.provider) &&
      (!view.status || a.status === view.status) &&
      (!q || searchable(a).includes(q)),
  );
  return out.sort((a, b) => {
    switch (view.sort) {
      case "name":
        return a.name.localeCompare(b.name);
      case "recent":
        return (b.last_used_ms ?? 0) - (a.last_used_ms ?? 0);
      case "status":
        return STATUS_ORDER[a.status] - STATUS_ORDER[b.status];
      default:
        return b.priority - a.priority || a.name.localeCompare(b.name);
    }
  });
}

export interface Page<T> {
  items: T[];
  page: number;
  pages: number;
  from: number;
  to: number;
  total: number;
}

export const PAGE_SIZE = 24;

export function paginate<T>(items: T[], page: number, pageSize = PAGE_SIZE): Page<T> {
  const pages = Math.max(1, Math.ceil(items.length / pageSize));
  const current = Math.min(Math.max(1, page), pages);
  const start = (current - 1) * pageSize;
  const slice = items.slice(start, start + pageSize);
  return {
    items: slice,
    page: current,
    pages,
    from: items.length === 0 ? 0 : start + 1,
    to: start + slice.length,
    total: items.length,
  };
}

/** Providers present in the data, with their account counts, ordered by name. */
export function providerCounts(accounts: Account[]): { provider: string; count: number }[] {
  const map = new Map<string, number>();
  for (const a of accounts) map.set(a.provider, (map.get(a.provider) ?? 0) + 1);
  return [...map]
    .map(([provider, count]) => ({ provider, count }))
    .sort((a, b) => b.count - a.count || a.provider.localeCompare(b.provider));
}

export function statusCounts(
  accounts: Account[],
  provider: string,
): { status: AccountStatus; count: number }[] {
  const map = new Map<AccountStatus, number>();
  for (const a of accounts) {
    if (provider && a.provider !== provider) continue;
    map.set(a.status, (map.get(a.status) ?? 0) + 1);
  }
  return [...map].map(([status, count]) => ({ status, count }));
}
