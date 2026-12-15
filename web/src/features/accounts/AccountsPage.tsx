import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate, useSearch } from "@tanstack/react-router";
import {
  Activity,
  ArrowDown,
  ArrowUp,
  ArrowUpDown,
  FilterX,
  Pause,
  Play,
  Plus,
  RefreshCw,
  Search,
  Trash2,
  Users,
  X,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { type Account, type AccountStatus, api } from "../../lib/api";
import { kindLabel } from "../../lib/entities";
import { providerKindFor } from "../../lib/providerHealth";
import { accountsQuery, providersQuery } from "../../lib/queries";
import { useNow } from "../../lib/useNow";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import {
  AnimatePresence,
  easeOutExpo,
  motion,
  Stagger,
  StaggerItem,
  useReducedMotion,
} from "../../ui/motion";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { Pager } from "../../ui/Pager";
import { Segmented } from "../../ui/Segmented";
import { Empty, ErrorState, errorText, Skeleton } from "../../ui/States";
import { useShell } from "../shell/ShellContext";
import { AccountActionsDialog } from "./AccountActionsDialog";
import { AccountCard } from "./AccountCard";
import { AddAccountDialog, type AddedAccountInfo } from "./AddAccountDialog";
import { type AccountView, filterAccounts, paginate, providerCounts, type SortKey } from "./filter";

const SORTS: { value: SortKey; label: string }[] = [
  { value: "priority", label: "Priority" },
  { value: "name", label: "Name" },
  { value: "recent", label: "Recently used" },
  { value: "status", label: "Status" },
];

const ACCOUNTS_PAGE_SIZE = 12;

export interface AccountsSearch {
  q?: string;
  status?: AccountStatus;
  sort?: SortKey;
}

const ACCOUNT_STATUSES: readonly AccountStatus[] = [
  "active",
  "cooling",
  "expired",
  "exhausted",
  "degraded",
  "quarantined",
  "paused",
  "unknown",
];

export function validateAccountsSearch(raw: Record<string, unknown>): AccountsSearch {
  const out: AccountsSearch = {};
  if (typeof raw.q === "string" && raw.q.length > 0) out.q = raw.q;
  if (typeof raw.status === "string" && (ACCOUNT_STATUSES as readonly string[]).includes(raw.status)) {
    out.status = raw.status as AccountStatus;
  }
  if (raw.sort === "priority" || raw.sort === "name" || raw.sort === "recent" || raw.sort === "status") {
    out.sort = raw.sort;
  }
  return out;
}

export function AccountsPage() {
  const { host } = useShell();
  const hostKey = host?.peerId ?? "";
  const accounts = useQuery(accountsQuery);
  const providers = useQuery(providersQuery);
  const qc = useQueryClient();
  const search = useSearch({ strict: false }) as AccountsSearch;
  const navigate = useNavigate();
  const [provider, setProvider] = useState("");
  const [page, setPage] = useState(1);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const [searchText, setSearchText] = useState(search.q ?? "");
  const searchTextRef = useRef(search.q ?? "");
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [addingProvider, setAddingProvider] = useState<string | null>(null);
  const [reloginAccount, setReloginAccount] = useState<Account | null>(null);
  const [addingOpen, setAddingOpen] = useState(false);
  const [managingId, setManagingId] = useState<string | null>(null);
  const [deleting, setDeleting] = useState<Account | null>(null);
  const [togglingAutoAdId, setTogglingAutoAdId] = useState<string | null>(null);
  const [resumingId, setResumingId] = useState<string | null>(null);
  const [autoAdErrors, setAutoAdErrors] = useState<Record<string, string>>({});
  const [bulkDelete, setBulkDelete] = useState(false);
  const [bulkMessage, setBulkMessage] = useState<string | null>(null);
  const [priorityOpen, setPriorityOpen] = useState(false);
  const [bulkPriority, setBulkPriority] = useState("1");
  const [refreshingQuota, setRefreshingQuota] = useState(false);
  const [refreshError, setRefreshError] = useState<string | null>(null);
  const [addedNotice, setAddedNotice] = useState<AddedAccountInfo | null>(null);
  const [mobileSearchOpen, setMobileSearchOpen] = useState(false);
  const now = useNow(1000);
  const reduce = useReducedMotion() || import.meta.env.MODE === "test";

  const urlSearch = search.q ?? "";
  useEffect(() => {
    if (urlSearch !== searchTextRef.current) {
      searchTextRef.current = urlSearch;
      setSearchText(urlSearch);
    }
  }, [urlSearch]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: reset selection and modals when switching hosts
  useEffect(() => {
    setSelected(new Set());
    setManagingId(null);
    setReloginAccount(null);
    setAddingOpen(false);
    setDeleting(null);
    setBulkDelete(false);
    setBulkMessage(null);
    setPriorityOpen(false);
    setRefreshError(null);
    setAddedNotice(null);
    setTogglingAutoAdId(null);
    setResumingId(null);
    setAutoAdErrors({});
    setPage(1);
  }, [hostKey]);

  const all = accounts.data ?? [];
  const view: AccountView = {
    search: search.q ?? "",
    provider,
    status: search.status ?? "",
    sort: search.sort ?? "priority",
  };
  const managing = managingId ? (all.find((a) => a.id === managingId) ?? null) : null;
  const kindFor = (providerId: string): string | undefined =>
    providers.data ? (providerKindFor(providerId, providers.data) ?? "") : undefined;
  const profileFor = (providerId: string) =>
    providers.data?.find((p) => p.id === providerId)?.profile ?? null;
  const filtered = filterAccounts(all, view);
  const current = paginate(filtered, page, ACCOUNTS_PAGE_SIZE);
  const tabs = providerCounts(all);
  const selectedInView = filtered.filter((a) => selected.has(a.id));
  const allSelected = filtered.length > 0 && selectedInView.length === filtered.length;

  const refresh = () => {
    void qc.invalidateQueries({ queryKey: ["accounts"] });
    void qc.invalidateQueries({ queryKey: ["providers"] });
    void qc.invalidateQueries({ queryKey: ["models"] });
    void qc.invalidateQueries({ queryKey: ["overview"] });
  };

  async function refreshAllQuota() {
    if (refreshingQuota) return;
    setRefreshingQuota(true);
    setRefreshError(null);
    try {
      const activeIds = all.filter((a) => a.status !== "paused").map((a) => a.id);
      const results = await Promise.allSettled(activeIds.map((id) => api.accounts.probe(id)));
      const failed = results.filter((r) => r.status === "rejected").length;
      if (failed > 0) {
        setRefreshError(`${failed} of ${activeIds.length} accounts could not be refreshed.`);
      }
      refresh();
    } finally {
      setRefreshingQuota(false);
    }
  }

  const toggleAutoAd = useMutation({
    mutationFn: ({ id, next }: { id: string; next: boolean }) => api.accounts.update(id, { auto_ad: next }),
    onMutate: ({ id }) => {
      setTogglingAutoAdId(id);
      setAutoAdErrors((prev) => {
        if (!(id in prev)) return prev;
        const { [id]: _ignored, ...rest } = prev;
        return rest;
      });
    },
    onSuccess: () => refresh(),
    onError: (err, { id }) => {
      setAutoAdErrors((prev) => ({ ...prev, [id]: errorText(err) }));
    },
    onSettled: (_data, _err, { id }) => {
      setTogglingAutoAdId((cur) => (cur === id ? null : cur));
    },
  });

  const resumeAccount = useMutation({
    mutationFn: (id: string) => api.accounts.update(id, { status: "active" }),
    onMutate: (id) => {
      setResumingId(id);
      setRefreshError(null);
    },
    onSuccess: () => refresh(),
    onError: (err) => setRefreshError(errorText(err)),
    onSettled: (_data, _err, id) => {
      setResumingId((cur) => (cur === id ? null : cur));
    },
  });

  const remove = useMutation({
    mutationFn: (id: string) => api.accounts.remove(id),
    onSuccess: (_data, id) => {
      setSelected((s) => {
        if (!s.has(id)) return s;
        const next = new Set(s);
        next.delete(id);
        return next;
      });
      refresh();
    },
  });

  const bulk = useMutation({
    mutationFn: async ({
      action,
      ids,
    }: {
      action: "paused" | "active" | "probe" | "up" | "down" | "delete" | { kind: "priority"; value: number };
      ids: string[];
    }) => {
      const byId = new Map(all.map((a) => [a.id, a]));
      const results = await Promise.allSettled(
        ids.map((id) => {
          if (typeof action !== "string") {
            return api.accounts.update(id, { priority: action.value });
          }
          if (action === "delete") return api.accounts.remove(id);
          if (action === "probe") return api.accounts.probe(id);
          if (action === "up") {
            const cur = byId.get(id)?.priority ?? 0;
            return api.accounts.update(id, { priority: cur + 1 });
          }
          if (action === "down") {
            const cur = byId.get(id)?.priority ?? 0;
            return api.accounts.update(id, { priority: Math.max(0, cur - 1) });
          }
          return api.accounts.update(id, { status: action });
        }),
      );
      const failed = results.filter((r) => r.status === "rejected").length;
      if (failed > 0) throw new Error(`${failed} of ${ids.length} accounts could not be updated.`);
    },
    onSuccess: (_data, { action, ids }) => {
      setBulkMessage(null);
      setPriorityOpen(false);
      if (action === "delete") {
        setSelected((s) => {
          const next = new Set(s);
          for (const id of ids) next.delete(id);
          return next;
        });
      }
      refresh();
    },
    onError: (e) => setBulkMessage(errorText(e)),
  });

  function setFilters(next: Partial<AccountView>) {
    const currentQ = searchTextRef.current;
    const nextSearch: AccountsSearch = {
      ...(currentQ ? { q: currentQ } : {}),
      ...(search.status ? { status: search.status } : {}),
      ...(search.sort && search.sort !== "priority" ? { sort: search.sort } : {}),
    };
    if ("provider" in next) setProvider(next.provider ?? "");
    if ("search" in next) {
      const value = next.search ?? "";
      searchTextRef.current = value;
      setSearchText(value);
      if (value) nextSearch.q = value;
      else delete nextSearch.q;
    }
    if ("status" in next) {
      if (next.status) nextSearch.status = next.status;
      else delete nextSearch.status;
    }
    if ("sort" in next) {
      if (next.sort && next.sort !== "priority") nextSearch.sort = next.sort;
      else delete nextSearch.sort;
    }
    void navigate({ to: "/accounts", search: nextSearch, replace: true });
    setPage(1);
  }

  function clearFilters() {
    setProvider("");
    searchTextRef.current = "";
    setSearchText("");
    void navigate({ to: "/accounts", search: {}, replace: true });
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

  function toggleAll() {
    setSelected((s) => {
      const copy = new Set(s);
      for (const a of filtered) {
        if (allSelected) copy.delete(a.id);
        else copy.add(a.id);
      }
      return copy;
    });
  }

  function openAdd(provider?: string) {
    setReloginAccount(null);
    setAddingProvider(provider ?? null);
    setAddingOpen(true);
  }

  function openRelogin(account: Account) {
    setReloginAccount(account);
    setAddingProvider(account.provider);
    setAddingOpen(true);
  }

  const hasPausedSelected = selectedInView.some((a) => a.status === "paused" || a.status === "quarantined");
  const bulkDeleteLabel =
    selectedInView.length === 1 ? "Delete 1 account" : `Delete ${selectedInView.length} accounts`;

  function runBulk(
    action: "paused" | "active" | "probe" | "up" | "down" | "delete" | { kind: "priority"; value: number },
  ) {
    const ids = selectedInView.map((a) => a.id);
    if (ids.length === 0) return Promise.resolve();
    return bulk.mutateAsync({ action, ids });
  }

  const providerOptions = [
    { value: "", label: "All", badge: all.length },
    ...tabs.map((t) => ({ value: t.provider, label: kindLabel(t.provider), badge: t.count })),
  ];

  const headerActions = (
    <>
      {all.length > 0 && (
        <Button
          variant="secondary"
          onClick={() => void refreshAllQuota()}
          disabled={refreshingQuota}
          busy={refreshingQuota}
          className="hidden sm:inline-flex"
        >
          <RefreshCw size={14} className={refreshingQuota ? "animate-spin" : ""} />
          Refresh quota
        </Button>
      )}
      <Button variant="primary" onClick={() => openAdd()} className="hidden sm:inline-flex">
        <Plus size={15} />
        Add account
      </Button>
      {all.length > 0 && (
        <Button
          variant="secondary"
          size="icon"
          onClick={() => setMobileSearchOpen((v) => !v)}
          aria-label="Filter accounts"
          aria-expanded={mobileSearchOpen}
          className="sm:hidden"
        >
          <Search size={17} />
        </Button>
      )}
      <Button
        variant="primary"
        onClick={() => openAdd()}
        aria-label="Add account"
        className="h-[38px] px-3.5 text-[13px] sm:hidden"
      >
        <Plus size={15} />
        Add
      </Button>
    </>
  );

  return (
    <Page>
      <PageHeader title="Accounts" count={accounts.data ? all.length : undefined} actions={headerActions} />

      {accounts.isPending && (
        <div
          className="grid grid-cols-1 gap-4 sm:grid-cols-2 xl:grid-cols-4"
          role="status"
          aria-label="Loading accounts"
        >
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
          <Empty
            icon={<Users size={20} />}
            title="No accounts yet"
            action={
              <Button variant="primary" onClick={() => openAdd()}>
                <Plus size={15} />
                Add account
              </Button>
            }
          >
            Sign in to a provider or paste an API key, and its accounts show up here with quota and status.
          </Empty>
        </section>
      )}

      {addedNotice && (
        <div
          role="status"
          className="mb-4 flex items-center justify-between gap-3 rounded-xl border border-ok/25 bg-ok/10 px-3.5 py-2.5 text-[13px] text-ok"
        >
          <span>
            {addedNotice.reloginName ? (
              <>
                <span className="font-semibold">{kindLabel(addedNotice.provider)}</span> session refreshed for{" "}
                <span className="font-semibold">{addedNotice.reloginName}</span>.
              </>
            ) : (
              <>
                <span className="font-semibold">{kindLabel(addedNotice.provider)}</span> account added to{" "}
                <span className="font-semibold">{addedNotice.hostName}</span>.
              </>
            )}
          </span>
          <button
            type="button"
            onClick={() => setAddedNotice(null)}
            aria-label="Dismiss account added notice"
            className="grid size-6 shrink-0 place-items-center rounded-md text-ok/80 hover:bg-ok/15 hover:text-ok"
          >
            <X size={14} />
          </button>
        </div>
      )}

      {refreshError && (
        <p role="alert" className="mb-4 rounded-xl bg-bad/10 px-3.5 py-2 text-[13px] text-bad">
          {refreshError}
        </p>
      )}

      {all.length > 0 && (
        <>
          <div className="mb-4 flex flex-col gap-3 xl:flex-row xl:items-center xl:justify-between">
            <div className="hidden sm:block">
              <Segmented
                options={providerOptions}
                value={view.provider}
                onChange={(provider) => setFilters({ provider })}
                ariaLabel="Provider"
              />
            </div>

            <div
              className="flex items-center gap-2 overflow-x-auto pb-1 sm:hidden"
              role="tablist"
              aria-label="Provider"
            >
              {providerOptions.map((opt) => {
                const active = opt.value === view.provider;
                return (
                  <button
                    key={opt.value || "all"}
                    type="button"
                    role="tab"
                    aria-selected={active}
                    onClick={() => setFilters({ provider: opt.value })}
                    className={`inline-flex h-8 shrink-0 items-center gap-1.5 rounded-full border px-3 text-xs whitespace-nowrap transition-colors ${
                      active
                        ? "border-line-3 bg-line-2 font-semibold text-fg"
                        : "border-line bg-panel text-fg-3"
                    }`}
                  >
                    <span>{opt.label}</span>
                    <span className="text-[11px] text-fg-3 num">{opt.badge}</span>
                  </button>
                );
              })}
            </div>

            <div
              className={`${
                mobileSearchOpen || view.search || view.status ? "flex" : "hidden"
              } flex-col gap-2 sm:flex sm:flex-row sm:items-center`}
            >
              <div className="relative flex min-w-0 flex-1 items-center sm:w-[260px] sm:flex-none">
                <Search size={14} className="pointer-events-none absolute left-3 text-fg-3" />
                <label htmlFor="accounts-search" className="sr-only">
                  Search accounts
                </label>
                <input
                  id="accounts-search"
                  ref={searchInputRef}
                  type="search"
                  value={searchText}
                  onChange={(e) => setFilters({ search: e.target.value })}
                  placeholder="Filter by name or email"
                  className="h-[38px] w-full rounded-xl border border-line bg-panel pr-10 pl-9 text-[13px] placeholder:text-fg-3 focus:border-lime/50 focus:outline-none"
                />
                {searchText && (
                  <button
                    type="button"
                    onClick={() => {
                      setFilters({ search: "" });
                      searchInputRef.current?.focus();
                    }}
                    aria-label="Clear search"
                    className="absolute right-1 grid size-9 place-items-center rounded-lg text-fg-3 transition-colors hover:bg-panel-2 hover:text-fg"
                  >
                    <X size={14} />
                  </button>
                )}
              </div>
              <div className="flex gap-2">
                <label className="sr-only" htmlFor="account-status">
                  Status
                </label>
                <select
                  id="account-status"
                  value={view.status}
                  onChange={(e) => setFilters({ status: e.target.value as AccountView["status"] })}
                  className="h-[38px] rounded-xl border border-line bg-panel pl-3.5 pr-8 text-[13px] focus:border-lime/50 focus:outline-none"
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
                  className="h-[38px] rounded-xl border border-line bg-panel pl-3.5 pr-8 text-[13px] focus:border-lime/50 focus:outline-none"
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
                  <Button size="sm" onClick={clearFilters}>
                    Clear filters
                  </Button>
                }
              >
                Try another name, provider or status.
              </Empty>
            </section>
          ) : (
            <div className={selectedInView.length > 0 ? "pb-52 sm:pb-28" : undefined}>
              <div className="mb-2 flex items-center px-1">
                <label className="flex min-h-11 cursor-pointer items-center gap-2.5 text-[13px] text-fg-2 sm:min-h-0">
                  <input
                    type="checkbox"
                    checked={allSelected}
                    ref={(el) => {
                      if (el) el.indeterminate = selectedInView.length > 0 && !allSelected;
                    }}
                    onChange={toggleAll}
                    aria-label={`Select all ${filtered.length} accounts in this view`}
                    className="size-4 cursor-pointer accent-lime"
                  />
                  {selectedInView.length > 0 ? (
                    <span className="font-semibold text-fg num">
                      {selectedInView.length} of {filtered.length} selected
                    </span>
                  ) : (
                    <span className="num">
                      {filtered.length} {filtered.length === 1 ? "account" : "accounts"}
                    </span>
                  )}
                </label>
              </div>
              <Stagger className="grid grid-cols-1 min-w-0 gap-4 sm:grid-cols-2 xl:grid-cols-4">
                {current.items.map((a) => (
                  <StaggerItem key={a.id}>
                    <AccountCard
                      account={a}
                      providerKind={kindFor(a.provider)}
                      providerProfile={profileFor(a.provider)}
                      now={now}
                      selected={selected.has(a.id)}
                      onSelect={(next) => toggle(a.id, next)}
                      onManage={() => setManagingId(a.id)}
                      onRelogin={() => openRelogin(a)}
                      onResume={() => resumeAccount.mutate(a.id)}
                      resuming={resumingId === a.id}
                      onToggleAutoAd={
                        a.provider === "freepi"
                          ? (next) => toggleAutoAd.mutate({ id: a.id, next })
                          : undefined
                      }
                      togglingAutoAd={togglingAutoAdId === a.id}
                      autoAdError={autoAdErrors[a.id] ?? null}
                    />
                  </StaggerItem>
                ))}
              </Stagger>
              <div className="mt-5">
                <Pager
                  page={current.page}
                  pages={current.pages}
                  total={current.total}
                  pageSize={ACCOUNTS_PAGE_SIZE}
                  onPage={setPage}
                />
              </div>
            </div>
          )}

          <AnimatePresence>
            {selectedInView.length > 0 && (
              <motion.div
                role="toolbar"
                aria-label="Bulk actions"
                initial={reduce ? false : { opacity: 0, y: 16 }}
                animate={{ opacity: 1, y: 0 }}
                exit={reduce ? undefined : { opacity: 0, y: 12 }}
                transition={{ duration: 0.24, ease: easeOutExpo }}
                className="fixed bottom-5 left-1/2 z-20 flex w-[calc(100vw-24px)] -translate-x-1/2 flex-col items-center gap-2 rounded-[16px] border border-line-3 bg-elevated/95 px-3 py-2 shadow-[0_16px_40px_rgb(0_0_0/0.6)] backdrop-blur-md sm:w-auto sm:max-w-[calc(100vw-24px)]"
              >
                <div className="flex flex-wrap items-center justify-center gap-1.5">
                  <span className="px-1.5 text-[13px] font-semibold num">
                    {selectedInView.length} selected
                  </span>
                  <span aria-hidden className="mx-0.5 h-5 w-px bg-line-3" />
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() => void runBulk("probe")}
                    disabled={bulk.isPending}
                  >
                    <Activity size={13} />
                    Probe
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() => void runBulk("paused")}
                    disabled={bulk.isPending}
                  >
                    <Pause size={13} />
                    Pause
                  </Button>
                  {hasPausedSelected && (
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => void runBulk("active")}
                      disabled={bulk.isPending}
                    >
                      <Play size={13} />
                      Resume
                    </Button>
                  )}
                  <Button
                    size="sm"
                    variant="ghost"
                    aria-expanded={priorityOpen}
                    onClick={() => setPriorityOpen((v) => !v)}
                    disabled={bulk.isPending}
                  >
                    <ArrowUpDown size={13} />
                    Priority
                  </Button>
                  <Button
                    size="sm"
                    variant="danger"
                    onClick={() => setBulkDelete(true)}
                    disabled={bulk.isPending}
                  >
                    <Trash2 size={13} />
                    Remove
                  </Button>
                  <button
                    type="button"
                    onClick={() => {
                      setSelected(new Set());
                      setPriorityOpen(false);
                    }}
                    aria-label="Clear selection"
                    className="grid size-7 place-items-center rounded-lg text-fg-3 hover:bg-panel-2 hover:text-fg"
                  >
                    <X size={14} />
                  </button>
                </div>

                {priorityOpen && (
                  <div className="flex flex-wrap items-center justify-center gap-2 border-t border-line-2 pt-2">
                    <Button
                      size="sm"
                      variant="secondary"
                      onClick={() => void runBulk("up")}
                      disabled={bulk.isPending}
                    >
                      <ArrowUp size={13} />
                      +1
                    </Button>
                    <Button
                      size="sm"
                      variant="secondary"
                      onClick={() => void runBulk("down")}
                      disabled={bulk.isPending}
                    >
                      <ArrowDown size={13} />
                      -1
                    </Button>
                    <div className="flex items-center gap-1.5">
                      <label htmlFor="bulk-priority-input" className="text-xs text-fg-3">
                        Set:
                      </label>
                      <input
                        id="bulk-priority-input"
                        type="number"
                        min={0}
                        max={100}
                        value={bulkPriority}
                        onChange={(e) => setBulkPriority(e.target.value)}
                        className="h-8 w-16 rounded-lg border border-line-2 bg-panel px-2 text-xs text-fg num focus:border-lime focus:outline-none"
                      />
                      <Button
                        size="sm"
                        variant="primary"
                        disabled={bulk.isPending}
                        onClick={() => {
                          const n = Math.max(0, Math.trunc(Number(bulkPriority) || 0));
                          void runBulk({ kind: "priority", value: n });
                        }}
                      >
                        Apply
                      </Button>
                    </div>
                  </div>
                )}

                {bulkMessage && (
                  <p role="alert" className="w-full px-1 text-center text-xs text-bad">
                    {bulkMessage}
                  </p>
                )}
              </motion.div>
            )}
          </AnimatePresence>
        </>
      )}

      <AddAccountDialog
        open={addingOpen}
        initialProvider={addingProvider ?? undefined}
        providerKind={reloginAccount ? kindFor(reloginAccount.provider) : undefined}
        reloginAccount={reloginAccount}
        onAdded={(info) => setAddedNotice(info)}
        onClose={() => {
          setAddingOpen(false);
          setAddingProvider(null);
          setReloginAccount(null);
        }}
      />
      <AccountActionsDialog
        account={managing}
        providerKind={managing ? kindFor(managing.provider) : undefined}
        onClose={() => setManagingId(null)}
        onDelete={(a) => setDeleting(a)}
        onRelogin={(a) => openRelogin(a)}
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
        title={bulkDeleteLabel}
        confirmLabel={bulkDeleteLabel}
        body={
          <>
            Remove <span className="font-semibold text-fg">{selectedInView.length}</span>{" "}
            {selectedInView.length === 1
              ? "selected account and stop using its quota"
              : "selected accounts and stop using their quota"}{" "}
            right away? This can't be undone.
          </>
        }
        onConfirm={() => runBulk("delete")}
      />
    </Page>
  );
}
