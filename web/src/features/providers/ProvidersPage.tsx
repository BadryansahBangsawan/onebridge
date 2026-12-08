import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Activity, GitBranch, Plug, Plus, X } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { type Account, api, type Provider, type TestAllItem } from "../../lib/api";
import { kindLabel } from "../../lib/entities";
import { groupAccountsByProvider } from "../../lib/providerHealth";
import { accountsQuery, providersQuery } from "../../lib/queries";
import { useNow } from "../../lib/useNow";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { Stagger, StaggerItem } from "../../ui/motion";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { Empty, ErrorState, errorText, Skeleton } from "../../ui/States";
import { AddAccountDialog, type AddedAccountInfo } from "../accounts/AddAccountDialog";
import { useShell } from "../shell/ShellContext";
import { AddProviderDialog } from "./AddProviderDialog";
import type { ProviderV3 } from "./api";
import { CustomProviderRow, ProviderCard } from "./ProviderCard";
import { ProviderSettingsDialog } from "./ProviderSettingsDialog";

/** Results an older server sends without `skipped`: the provider was not tested at all. */
const SKIPPED_CODES = new Set(["disabled", "no_active_account", "not_found"]);

export function ProvidersPage() {
  const { host } = useShell();
  const hostKey = host?.peerId ?? "";
  const providers = useQuery(providersQuery);
  const accounts = useQuery(accountsQuery);
  const qc = useQueryClient();
  const now = useNow(5000);
  const [adding, setAdding] = useState(false);
  const [configuring, setConfiguring] = useState<Provider | null>(null);
  const [deleting, setDeleting] = useState<Provider | null>(null);
  const [reloginTarget, setReloginTarget] = useState<{ account: Account; kind: string } | null>(null);
  const [addedNotice, setAddedNotice] = useState<AddedAccountInfo | null>(null);
  const [resumingProviderId, setResumingProviderId] = useState<string | null>(null);
  const [resumeErrors, setResumeErrors] = useState<Record<string, string>>({});
  const [testAllRun, setTestAllRun] = useState(0);
  const [testResults, setTestResults] = useState<Record<string, TestAllItem>>({});
  const [testSummary, setTestSummary] = useState<{ passed: number; total: number; skipped: number } | null>(
    null,
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: reset per-host test state and dialogs when switching hosts
  useEffect(() => {
    setConfiguring(null);
    setDeleting(null);
    setReloginTarget(null);
    setAddedNotice(null);
    setResumingProviderId(null);
    setResumeErrors({});
    setTestResults({});
    setTestSummary(null);
  }, [hostKey]);

  const accountsByProvider = useMemo(() => groupAccountsByProvider(accounts.data), [accounts.data]);

  const resumeAccounts = useMutation({
    mutationFn: async ({ providerId, targets }: { providerId: string; targets: Account[] }) => {
      const results = await Promise.allSettled(
        targets.map((acc) => api.accounts.update(acc.id, { status: "active" })),
      );
      const failed = results.filter((r) => r.status === "rejected").length;
      if (failed > 0) {
        throw new Error(`${failed} of ${targets.length} accounts could not be resumed.`);
      }
      return providerId;
    },
    onMutate: ({ providerId }) => {
      setResumingProviderId(providerId);
      setResumeErrors((prev) => {
        if (!(providerId in prev)) return prev;
        const { [providerId]: _ignored, ...rest } = prev;
        return rest;
      });
    },
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["accounts"] });
      void qc.invalidateQueries({ queryKey: ["providers"] });
      void qc.invalidateQueries({ queryKey: ["overview"] });
    },
    onError: (err, { providerId }) => {
      setResumeErrors((prev) => ({ ...prev, [providerId]: errorText(err) }));
    },
    onSettled: (_data, _err, { providerId }) => {
      setResumingProviderId((cur) => (cur === providerId ? null : cur));
    },
  });

  const testAll = useMutation({
    mutationFn: () => api.providers.testAll(),
    onSuccess: (res) => {
      const next: Record<string, TestAllItem> = {};
      let passed = 0;
      let skipped = 0;
      for (const item of res.results) {
        next[item.provider] = item;
        if (item.ok) passed += 1;
        else if (item.skipped ?? SKIPPED_CODES.has(item.error ?? "")) skipped += 1;
      }
      setTestResults(next);
      setTestAllRun((n) => n + 1);
      setTestSummary({ passed, total: res.results.length - skipped, skipped });
      void qc.invalidateQueries({ queryKey: ["providers"] });
    },
  });

  function runTestAll() {
    if (testAll.isPending || list.length === 0) return;
    testAll.mutate();
  }

  const remove = useMutation({
    mutationFn: (id: string) => api.providers.remove(id),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["providers"] });
      void qc.invalidateQueries({ queryKey: ["models"] });
    },
  });

  const list = (providers.data ?? []) as ProviderV3[];
  const customProviders = list.filter((p) => p.removable || p.kind === "openai-compat");
  const builtinProviders = list.filter((p) => !p.removable && p.kind !== "openai-compat");

  const badge =
    list.length > 0 ? (
      <span className="inline-flex h-6 items-center rounded-full border border-line-2 bg-panel px-2.5 text-xs text-fg-3 num">
        {builtinProviders.length} built-in
        {customProviders.length > 0 ? ` · ${customProviders.length} custom` : ""}
      </span>
    ) : undefined;

  const headerActions = (
    <>
      <Link
        to="/routing"
        className="hidden h-[38px] items-center gap-2 rounded-xl border border-line bg-panel px-3.5 text-[13px] font-medium text-fg transition-colors hover:border-line-2 hover:bg-panel-2 md:inline-flex"
      >
        <GitBranch size={14} className="text-fg-2" />
        Failover &amp; combos
      </Link>
      {list.length > 0 && (
        <>
          <Button
            variant="secondary"
            onClick={runTestAll}
            disabled={testAll.isPending}
            busy={testAll.isPending}
            className="hidden sm:inline-flex"
          >
            <Activity size={14} className={testAll.isPending ? "animate-pulse" : ""} />
            {testAll.isPending ? "Testing…" : "Test all"}
          </Button>
          <Button
            variant="secondary"
            size="icon"
            onClick={runTestAll}
            disabled={testAll.isPending}
            aria-label="Test all providers"
            className="sm:hidden"
          >
            <Activity size={16} className={testAll.isPending ? "animate-pulse" : ""} />
          </Button>
        </>
      )}
      <Button variant="primary" onClick={() => setAdding(true)} className="hidden sm:inline-flex">
        <Plus size={15} />
        Add provider
      </Button>
      <Button
        variant="primary"
        size="icon"
        onClick={() => setAdding(true)}
        aria-label="Add provider"
        className="sm:hidden"
      >
        <Plus size={17} />
      </Button>
    </>
  );

  return (
    <Page>
      <PageHeader title="Providers" badge={badge} actions={headerActions} />

      {providers.isPending && (
        <div
          className="grid grid-cols-1 gap-4 md:grid-cols-2 xl:grid-cols-3"
          role="status"
          aria-label="Loading providers"
        >
          {[0, 1, 2, 3, 4, 5].map((i) => (
            <Skeleton key={i} className="h-[340px]" />
          ))}
        </div>
      )}

      {providers.isError && (
        <section className="panel">
          <ErrorState
            error={providers.error}
            onRetry={() => providers.refetch()}
            retrying={providers.isFetching}
          />
        </section>
      )}

      {providers.data?.length === 0 && (
        <section className="panel">
          <Empty
            icon={<Plug size={20} />}
            title="No providers set up"
            action={
              <Button variant="primary" onClick={() => setAdding(true)}>
                <Plus size={15} />
                Add provider
              </Button>
            }
          >
            Providers appear here once they are enabled on this host. You can also register any
            OpenAI-compatible upstream.
          </Empty>
        </section>
      )}

      {testAll.isError && (
        <div
          role="alert"
          className="mb-4 flex items-center justify-between gap-3 rounded-xl bg-bad/10 px-3.5 py-2.5 text-[13px] text-bad"
        >
          <span>{errorText(testAll.error)}</span>
          <Button size="sm" variant="ghost" onClick={runTestAll} disabled={testAll.isPending}>
            Retry
          </Button>
        </div>
      )}

      {addedNotice && (
        <div
          role="status"
          className="mb-4 flex items-center justify-between gap-3 rounded-xl border border-ok/25 bg-ok/10 px-3.5 py-2.5 text-[13px] text-ok"
        >
          <span>
            <span className="font-semibold">{kindLabel(addedNotice.provider)}</span> session refreshed
            {addedNotice.reloginName ? (
              <>
                {" "}
                for <span className="font-semibold">{addedNotice.reloginName}</span>
              </>
            ) : null}
            .
          </span>
          <button
            type="button"
            onClick={() => setAddedNotice(null)}
            aria-label="Dismiss account notice"
            className="grid size-6 shrink-0 place-items-center rounded-md text-ok/80 hover:bg-ok/15 hover:text-ok"
          >
            <X size={14} />
          </button>
        </div>
      )}

      {testSummary && (
        <div
          role="status"
          className={`mb-4 flex items-center justify-between gap-3 rounded-xl border px-3.5 py-2.5 text-[13px] ${
            testSummary.passed === testSummary.total && testSummary.total > 0
              ? "border-ok/25 bg-ok/10 text-ok"
              : "border-line-2 bg-panel-2 text-fg-2"
          }`}
        >
          <span className="font-medium num">
            Test all finished: {testSummary.passed} of {testSummary.total} passed
            {testSummary.skipped > 0 ? ` · ${testSummary.skipped} skipped` : ""}.
          </span>
          <button
            type="button"
            onClick={() => setTestSummary(null)}
            aria-label="Dismiss test all summary"
            className="grid size-6 shrink-0 place-items-center rounded-md opacity-80 hover:bg-panel hover:opacity-100"
          >
            <X size={14} />
          </button>
        </div>
      )}

      {builtinProviders.length > 0 && (
        <Stagger className="grid grid-cols-1 min-w-0 gap-4 md:grid-cols-2 xl:grid-cols-3">
          {builtinProviders.map((p) => {
            const ext = testResults[p.id];
            return (
              <StaggerItem key={p.id}>
                <ProviderCard
                  provider={p}
                  accounts={accountsByProvider ? (accountsByProvider.get(p.id) ?? []) : undefined}
                  now={now}
                  externalTest={ext ? { run: testAllRun, item: ext } : null}
                  onConfigure={() => setConfiguring(p)}
                  onDelete={() => setDeleting(p)}
                  onReloginAccount={(account) => setReloginTarget({ account, kind: p.kind })}
                  onResumeAccounts={(targets) => resumeAccounts.mutate({ providerId: p.id, targets })}
                  resuming={resumingProviderId === p.id}
                  resumeError={resumeErrors[p.id] ?? null}
                />
              </StaggerItem>
            );
          })}
        </Stagger>
      )}

      {list.length > 0 && (
        <div className="mt-4 flex flex-col gap-3">
          {customProviders.length > 0 ? (
            customProviders.map((p, idx) => {
              const ext = testResults[p.id];
              return (
                <CustomProviderRow
                  key={p.id}
                  provider={p}
                  accounts={accountsByProvider ? (accountsByProvider.get(p.id) ?? []) : undefined}
                  now={now}
                  externalTest={ext ? { run: testAllRun, item: ext } : null}
                  onConfigure={() => setConfiguring(p)}
                  onDelete={() => setDeleting(p)}
                  onAddCustom={() => setAdding(true)}
                  showAddButton={idx === customProviders.length - 1}
                  onReloginAccount={(account) => setReloginTarget({ account, kind: p.kind })}
                  onResumeAccounts={(targets) => resumeAccounts.mutate({ providerId: p.id, targets })}
                  resuming={resumingProviderId === p.id}
                  resumeError={resumeErrors[p.id] ?? null}
                />
              );
            })
          ) : (
            <div className="panel flex flex-wrap items-center justify-between gap-3 px-5 py-3.5">
              <div className="min-w-0">
                <p className="text-[14px] font-semibold text-fg">Custom OpenAI-compatible bridge</p>
                <p className="mt-0.5 text-xs text-fg-3">
                  Register any OpenAI-compatible upstream with its own model prefix and auth — no rebuild
                  needed.
                </p>
              </div>
              <button
                type="button"
                onClick={() => setAdding(true)}
                className="inline-flex h-[34px] shrink-0 items-center gap-1.5 rounded-[10px] border border-lime/35 bg-olive-tint px-3.5 text-[12.5px] font-semibold text-lime transition-colors hover:border-lime/55 hover:bg-lime/15"
              >
                <Plus size={13} />
                Custom bridge
              </button>
            </div>
          )}
        </div>
      )}

      <AddProviderDialog open={adding} onClose={() => setAdding(false)} />
      {reloginTarget && (
        <AddAccountDialog
          open
          initialProvider={reloginTarget.account.provider}
          providerKind={reloginTarget.kind}
          reloginAccount={reloginTarget.account}
          onAdded={(info) => setAddedNotice(info)}
          onClose={() => setReloginTarget(null)}
        />
      )}
      <ProviderSettingsDialog provider={configuring} onClose={() => setConfiguring(null)} />
      <ConfirmDialog
        open={deleting !== null}
        onClose={() => setDeleting(null)}
        title="Delete provider"
        confirmLabel="Delete provider"
        body={
          <>
            Remove <span className="font-semibold text-fg">{deleting?.display || deleting?.id}</span> and stop
            serving <span className="num">/p/{deleting?.id}/v1</span>? Accounts on this instance stop working
            until it is added again.
          </>
        }
        onConfirm={() => (deleting ? remove.mutateAsync(deleting.id) : Promise.resolve())}
      />
    </Page>
  );
}
