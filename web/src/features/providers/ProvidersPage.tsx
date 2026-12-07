import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Activity, ArrowUpRight, GitBranch, Plug, Plus } from "lucide-react";
import { useMemo, useState } from "react";
import { api, type Provider, type TestResult } from "../../lib/api";
import { combosQuery, providersQuery, usageQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { Empty, ErrorState, Skeleton } from "../../ui/States";
import { AddProviderDialog } from "./AddProviderDialog";
import { ProviderCard, type ProviderMetrics } from "./ProviderCard";
import { ProviderSettingsDialog } from "./ProviderSettingsDialog";

export function ProvidersPage() {
  const providers = useQuery(providersQuery);
  const usage = useQuery(usageQuery(30));
  const combos = useQuery(combosQuery);
  const qc = useQueryClient();
  const [adding, setAdding] = useState(false);
  const [configuring, setConfiguring] = useState<Provider | null>(null);
  const [deleting, setDeleting] = useState<Provider | null>(null);
  const [testingAll, setTestingAll] = useState(false);
  const [testResults, setTestResults] = useState<Record<string, TestResult>>({});

  const metricsByProvider = useMemo(() => {
    const out = new Map<string, ProviderMetrics>();
    if (!usage.data) return out;
    for (const p of usage.data.by_provider) {
      out.set(p.provider, { requests: p.requests });
    }
    const grouped = new Map<string, { req: number; succSum: number; ttftSum: number; ttftReq: number }>();
    for (const m of usage.data.by_model) {
      const cur = grouped.get(m.provider) ?? { req: 0, succSum: 0, ttftSum: 0, ttftReq: 0 };
      cur.req += m.requests;
      cur.succSum += m.success_rate * m.requests;
      if (m.ttft_p50_ms != null) {
        cur.ttftSum += m.ttft_p50_ms * m.requests;
        cur.ttftReq += m.requests;
      }
      grouped.set(m.provider, cur);
    }
    for (const [prov, g] of grouped) {
      const existing = out.get(prov) ?? { requests: g.req };
      out.set(prov, {
        requests: existing.requests || g.req,
        successRate: g.req > 0 ? g.succSum / g.req : undefined,
        ttftMs: g.ttftReq > 0 ? g.ttftSum / g.ttftReq : undefined,
      });
    }
    return out;
  }, [usage.data]);

  async function runTestAll() {
    const list = (providers.data ?? []).filter((p) => p.enabled);
    if (testingAll || list.length === 0) return;
    setTestingAll(true);
    try {
      const settled = await Promise.allSettled(
        list.map(async (p) => [p.id, await api.providers.test(p.id)] as const),
      );
      const next: Record<string, TestResult> = { ...testResults };
      for (const item of settled) {
        if (item.status === "fulfilled") {
          next[item.value[0]] = item.value[1];
        }
      }
      setTestResults(next);
    } finally {
      setTestingAll(false);
    }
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
            onClick={() => void runTestAll()}
            disabled={testingAll}
            busy={testingAll}
            className="hidden sm:inline-flex"
          >
            <Activity size={14} className={testingAll ? "animate-pulse" : ""} />
            {testingAll ? "Testing…" : "Test all"}
          </Button>
          <Button
            variant="secondary"
            size="icon"
            onClick={() => void runTestAll()}
            disabled={testingAll}
            aria-label="Test all providers"
            className="sm:hidden"
          >
            <Activity size={16} className={testingAll ? "animate-pulse" : ""} />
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

      {list.length > 0 && (
        <div className="grid min-w-0 gap-4 md:grid-cols-2 xl:grid-cols-4">
          {list.map((p) => (
            <ProviderCard
              key={p.id}
              provider={p}
              metrics={metricsByProvider.get(p.id)}
              externalTest={testResults[p.id] ?? null}
              onConfigure={() => setConfiguring(p)}
              onDelete={() => setDeleting(p)}
            />
          ))}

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
