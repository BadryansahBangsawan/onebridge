import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Activity, ArrowUpRight, GitBranch, Plug, Plus, X } from "lucide-react";
import { useEffect, useState } from "react";
import { api, type Provider, type TestAllItem } from "../../lib/api";
import { combosQuery, providersQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { Empty, ErrorState, errorText, Skeleton } from "../../ui/States";
import { useShell } from "../shell/ShellContext";
import { AddProviderDialog } from "./AddProviderDialog";
import { ProviderCard } from "./ProviderCard";
import { ProviderSettingsDialog } from "./ProviderSettingsDialog";

export function ProvidersPage() {
  const { host } = useShell();
  const hostKey = host?.peerId ?? "";
  const providers = useQuery(providersQuery);
  const combos = useQuery(combosQuery);
  const qc = useQueryClient();
  const [adding, setAdding] = useState(false);
  const [configuring, setConfiguring] = useState<Provider | null>(null);
  const [deleting, setDeleting] = useState<Provider | null>(null);
  const [testAllRun, setTestAllRun] = useState(0);
  const [testResults, setTestResults] = useState<Record<string, TestAllItem>>({});
  const [testSummary, setTestSummary] = useState<{ passed: number; total: number } | null>(null);

  // biome-ignore lint/correctness/useExhaustiveDependencies: reset per-host test state and dialogs when switching hosts
  useEffect(() => {
    setConfiguring(null);
    setDeleting(null);
    setTestResults({});
    setTestSummary(null);
  }, [hostKey]);

  const testAll = useMutation({
    mutationFn: () => api.providers.testAll(),
    onSuccess: (res) => {
      const next: Record<string, TestAllItem> = {};
      let passed = 0;
      for (const item of res.results) {
        next[item.provider] = item;
        if (item.ok) passed += 1;
      }
      setTestResults(next);
      setTestAllRun((n) => n + 1);
      setTestSummary({ passed, total: res.results.length });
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

  const list = providers.data ?? [];
  const comboList = combos.data ?? [];

  const headerActions = (
    <>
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
      <PageHeader
        title="Providers"
        count={providers.data ? list.length : undefined}
        actions={headerActions}
      />

      {providers.isPending && (
        <div
          className="grid gap-4 md:grid-cols-2 xl:grid-cols-4"
          role="status"
          aria-label="Loading providers"
        >
          {[0, 1, 2, 3].map((i) => (
            <Skeleton key={i} className="h-[360px]" />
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
            Test all finished: {testSummary.passed} of {testSummary.total} passed.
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

      {list.length > 0 && (
        <div className="grid min-w-0 gap-4 md:grid-cols-2 xl:grid-cols-4">
          {list.map((p) => {
            const ext = testResults[p.id];
            return (
              <ProviderCard
                key={p.id}
                provider={p}
                externalTest={ext ? { run: testAllRun, item: ext } : null}
                onConfigure={() => setConfiguring(p)}
                onDelete={() => setDeleting(p)}
              />
            );
          })}

          {comboList.length > 0 && (
            <section className="panel flex min-w-0 flex-col gap-4 p-4 sm:p-[22px] md:col-span-2">
              <div className="flex items-start justify-between gap-3">
                <div>
                  <h2 className="text-base font-semibold">Failover & combos</h2>
                  <p className="mt-0.5 text-xs text-fg-3">
                    Explicit fallback chains tried top to bottom before the first token.
                  </p>
                </div>
                <Link
                  to="/models"
                  className="inline-flex shrink-0 items-center gap-1 text-xs font-medium text-fg-3 hover:text-fg"
                >
                  Manage
                  <ArrowUpRight size={13} />
                </Link>
              </div>
              <ul className="flex flex-col gap-2">
                {comboList.slice(0, 4).map((combo, idx) => (
                  <li
                    key={combo.name}
                    className={`flex h-12 items-center justify-between gap-3 rounded-[14px] border px-3 text-[13px] ${
                      idx === 0 ? "border-lime/25 bg-panel-2" : "border-line bg-panel-2"
                    }`}
                  >
                    <div className="flex min-w-0 items-center gap-2.5">
                      <GitBranch
                        size={15}
                        className={idx === 0 ? "shrink-0 text-lime" : "shrink-0 text-fg-3"}
                      />
                      <span className="shrink-0 font-semibold">{combo.name}</span>
                      <span className="min-w-0 truncate text-xs text-fg-3">
                        {combo.steps.map((s) => s.model).join(" → ")}
                      </span>
                    </div>
                    <span
                      className={`shrink-0 text-xs font-medium num ${idx === 0 ? "text-lime" : "text-fg-3"}`}
                    >
                      {idx === 0 ? "primary" : `${combo.steps.length} steps`}
                    </span>
                  </li>
                ))}
              </ul>
              <div className="mt-auto flex flex-col gap-2.5 border-t border-line pt-3.5 text-[12.5px]">
                <div className="flex items-center justify-between">
                  <span className="text-fg-3">Active chains</span>
                  <Link
                    to="/models"
                    className="inline-flex items-center gap-1 font-medium text-fg-2 hover:text-fg num"
                  >
                    {comboList.length} {comboList.length === 1 ? "chain" : "chains"}
                    <ArrowUpRight size={13} className="text-fg-3" />
                  </Link>
                </div>
              </div>
            </section>
          )}
        </div>
      )}

      <AddProviderDialog open={adding} onClose={() => setAdding(false)} />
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
