import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { FilterX, Search, Trash2, Users } from "lucide-react";
import { useState } from "react";
import { type Account, api } from "../../lib/api";
import { kindLabel } from "../../lib/entities";
import { accountsQuery } from "../../lib/queries";
import { useNow } from "../../lib/useNow";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { Empty, ErrorState, errorText, Skeleton } from "../../ui/States";
import { AccountActionsDialog } from "./AccountActionsDialog";
import { AccountCard } from "./AccountCard";
import { AddAccountDialog } from "./AddAccountDialog";
import {
  type AccountView,
  EMPTY_VIEW,
  filterAccounts,
  paginate,
  providerCounts,
  type SortKey,
} from "./filter";

const SORTS: { value: SortKey; label: string }[] = [
  { value: "priority", label: "Priority" },
  { value: "name", label: "Name" },
  { value: "recent", label: "Recently used" },
  { value: "status", label: "Status" },
];

export function AccountsPage() {
  const accounts = useQuery(accountsQuery);
  const qc = useQueryClient();
  const [view, setView] = useState<AccountView>(EMPTY_VIEW);
  const [page, setPage] = useState(1);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [adding, setAdding] = useState(false);
  const [managing, setManaging] = useState<Account | null>(null);
  const [deleting, setDeleting] = useState<Account | null>(null);
  const [bulkDelete, setBulkDelete] = useState(false);
  const [bulkMessage, setBulkMessage] = useState<string | null>(null);
  const now = useNow(1000);

  const all = accounts.data ?? [];
  const filtered = filterAccounts(all, view);
  const current = paginate(filtered, page);
  const tabs = providerCounts(all);

  const refresh = () => {
    void qc.invalidateQueries({ queryKey: ["accounts"] });
    void qc.invalidateQueries({ queryKey: ["providers"] });
  };

  const remove = useMutation({
    mutationFn: (id: string) => api.accounts.remove(id),
    onSuccess: refresh,
  });

  const bulk = useMutation({
    mutationFn: async (action: "paused" | "active" | "delete") => {
      const ids = [...selected];
      const results = await Promise.allSettled(
        ids.map((id) =>
          action === "delete" ? api.accounts.remove(id) : api.accounts.update(id, { status: action }),
        ),
      );
      const failed = results.filter((r) => r.status === "rejected").length;
      if (failed > 0) throw new Error(`${failed} of ${ids.length} accounts could not be updated.`);
    },
    onSuccess: () => {
      setBulkMessage(null);
      setSelected(new Set());
      refresh();
    },
    onError: (e) => setBulkMessage(errorText(e)),
  });

  function setFilters(next: Partial<AccountView>) {
    setView((v) => ({ ...v, ...next }));
    setPage(1);
  }

  function toggle(id: string, next: boolean) {
    setSelected((s) => {
      const copy = new Set(s);
      if (next) copy.add(id);
      else copy.delete(id);
      return copy;
    });
  }

  const addButton = (
    <Button variant="primary" size="sm" onClick={() => setAdding(true)}>
      <Users size={14} />
      Add account
    </Button>
  );

  return (
    <Page>
      <PageHeader
        title="Accounts"
        badge={accounts.data && <span className="text-[15px] text-fg-3 num">{all.length}</span>}
        actions={all.length > 0 ? addButton : undefined}
      />

      {accounts.isPending && (
        <div className="grid gap-4 sm:grid-cols-2 xl:grid-cols-4" role="status" aria-label="Loading accounts">
          {[0, 1, 2, 3, 4, 5, 6, 7].map((i) => (
            <Skeleton key={i} className="h-[220px]" />
          ))}
        </div>
      )}

      {accounts.isError && (
        <section className="panel">
          <ErrorState
            error={accounts.error}
            onRetry={() => accounts.refetch()}
            retrying={accounts.isFetching}
          />
        </section>
      )}

      {accounts.data && all.length === 0 && (
        <section className="panel">
          <Empty icon={<Users size={20} />} title="No accounts yet" action={addButton}>
            Sign in to a provider or paste an API key, and its accounts show up here with quota and status.
          </Empty>
        </section>
      )}

      {all.length > 0 && (
        <>
          <div className="mb-4 flex flex-col gap-3">
            <div
              className="flex items-center gap-2 overflow-x-auto pb-1"
              role="tablist"
              aria-label="Provider"
            >
              <Tab
                active={view.provider === ""}
                onClick={() => setFilters({ provider: "" })}
                label="All"
                count={all.length}
              />
              {tabs.map((t) => (
                <Tab
                  key={t.provider}
                  active={view.provider === t.provider}
                  onClick={() => setFilters({ provider: t.provider })}
                  label={kindLabel(t.provider)}
                  count={t.count}
                />
              ))}
            </div>
            <div className="flex flex-col gap-2 sm:flex-row sm:items-center">
              <label className="relative flex min-w-0 flex-1 items-center sm:max-w-[300px]">
                <Search size={15} className="pointer-events-none absolute left-3 text-fg-3" />
                <span className="sr-only">Search accounts</span>
                <input
                  type="search"
                  value={view.search}
                  onChange={(e) => setFilters({ search: e.target.value })}
                  placeholder="Search name, group or email"
                  className="h-[38px] w-full rounded-xl border border-line bg-panel pr-3 pl-9 text-[13px] placeholder:text-fg-3 focus:border-lime/50 focus:outline-none"
                />
              </label>
              <div className="flex gap-2">
                <label className="sr-only" htmlFor="account-status">
                  Status
                </label>
                <select
                  id="account-status"
                  value={view.status}
                  onChange={(e) => setFilters({ status: e.target.value as AccountView["status"] })}
                  className="h-[38px] rounded-xl border border-line bg-panel px-3 text-[13px] focus:border-lime/50 focus:outline-none"
                >
                  <option value="">Any status</option>
                  <option value="active">Active</option>
                  <option value="cooling">Cooling down</option>
                  <option value="expired">Expired</option>
                  <option value="exhausted">Exhausted</option>
                  <option value="degraded">Degraded</option>
                  <option value="quarantined">Quarantined</option>
                  <option value="paused">Paused</option>
                  <option value="unknown">Unknown</option>
                </select>
                <label className="sr-only" htmlFor="account-sort">
                  Sort
                </label>
                <select
                  id="account-sort"
                  value={view.sort}
                  onChange={(e) => setFilters({ sort: e.target.value as SortKey })}
                  className="h-[38px] rounded-xl border border-line bg-panel px-3 text-[13px] focus:border-lime/50 focus:outline-none"
                >
                  {SORTS.map((s) => (
                    <option key={s.value} value={s.value}>
                      Sort: {s.label}
                    </option>
                  ))}
                </select>
              </div>
            </div>
          </div>

          {filtered.length === 0 ? (
            <section className="panel">
              <Empty
                icon={<FilterX size={20} />}
                title="No accounts match"
                action={
                  <Button size="sm" onClick={() => setView(EMPTY_VIEW)}>
                    Clear filters
                  </Button>
                }
              >
                Try another name, provider or status.
              </Empty>
            </section>
          ) : (
            <>
              <div className="grid gap-4 sm:grid-cols-2 xl:grid-cols-4">
                {current.items.map((a) => (
                  <AccountCard
                    key={a.id}
                    account={a}
                    now={now}
                    selected={selected.has(a.id)}
                    onSelect={(next) => toggle(a.id, next)}
                    onManage={() => setManaging(a)}
                  />
                ))}
              </div>
              {current.pages > 1 && (
                <nav className="mt-5 flex items-center justify-between gap-3" aria-label="Accounts pages">
                  <p className="text-xs text-fg-3 num">
                    {current.from}–{current.to} of {current.total}
                  </p>
                  <div className="flex items-center gap-2">
                    <Button size="sm" onClick={() => setPage(current.page - 1)} disabled={current.page <= 1}>
                      Previous
                    </Button>
                    <span className="text-xs text-fg-3 num">
                      {current.page} / {current.pages}
                    </span>
                    <Button
                      size="sm"
                      onClick={() => setPage(current.page + 1)}
                      disabled={current.page >= current.pages}
                    >
                      Next
                    </Button>
                  </div>
                </nav>
              )}
            </>
          )}

          {selected.size > 0 && (
            <div
              role="toolbar"
              aria-label="Bulk actions"
              className="fixed bottom-5 left-1/2 z-20 flex -translate-x-1/2 items-center gap-2 rounded-2xl border border-line-2 bg-panel px-3 py-2 shadow-[0_16px_40px_rgb(0_0_0/0.5)]"
            >
              <span className="px-1 text-[13px] font-semibold num">{selected.size} selected</span>
              <Button size="sm" onClick={() => bulk.mutate("paused")} disabled={bulk.isPending}>
                Pause
              </Button>
              <Button size="sm" onClick={() => bulk.mutate("active")} disabled={bulk.isPending}>
                Resume
              </Button>
              <Button
                size="sm"
                variant="danger"
                onClick={() => setBulkDelete(true)}
                disabled={bulk.isPending}
              >
                <Trash2 size={14} />
                Delete
              </Button>
              <Button size="sm" variant="ghost" onClick={() => setSelected(new Set())}>
                Clear
              </Button>
              {bulkMessage && (
                <p role="alert" className="max-w-[220px] text-xs text-bad">
                  {bulkMessage}
                </p>
              )}
            </div>
          )}
        </>
      )}

      <AddAccountDialog open={adding} onClose={() => setAdding(false)} />
      <AccountActionsDialog
        account={managing}
        onClose={() => setManaging(null)}
        onDelete={(a) => setDeleting(a)}
      />
      <ConfirmDialog
        open={deleting !== null}
        onClose={() => setDeleting(null)}
        title="Delete account"
        confirmLabel="Delete account"
        body={
          <>
            Delete <span className="font-semibold text-fg">{deleting?.label || deleting?.name}</span>? Its
            quota and session stop being used right away. This can't be undone.
          </>
        }
        onConfirm={() => (deleting ? remove.mutateAsync(deleting.id) : Promise.resolve())}
      />
      <ConfirmDialog
        open={bulkDelete}
        onClose={() => setBulkDelete(false)}
        title={`Delete ${selected.size} accounts`}
        confirmLabel={`Delete ${selected.size} accounts`}
        body={
          <>
            Remove <span className="font-semibold text-fg">{selected.size}</span> selected accounts and stop
            using their quota right away? This can't be undone.
          </>
        }
        onConfirm={() => bulk.mutateAsync("delete")}
      />
    </Page>
  );
}

function Tab({
  active,
  onClick,
  label,
  count,
}: {
  active: boolean;
  onClick: () => void;
  label: string;
  count: number;
}) {
  return (
    <button
      type="button"
      role="tab"
      aria-selected={active}
      onClick={onClick}
      className={`inline-flex h-[34px] shrink-0 items-center gap-1.5 rounded-[9px] px-3 text-[13px] whitespace-nowrap ${
        active ? "bg-raise font-semibold text-fg" : "font-medium text-fg-3 hover:text-fg"
      }`}
    >
      {label}
      <span className="text-xs text-fg-3 num">{count}</span>
    </button>
  );
}
