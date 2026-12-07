import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Boxes, FilterX, Play, Plus, RefreshCw, Search } from "lucide-react";
import { type ReactNode, useEffect, useMemo, useState } from "react";
import type { ModelWithOverride } from "../../lib/adminExtras";
import { api, type Model, type TestResult } from "../../lib/api";
import { CAP_LABEL, capLabels, formatContext, formatMs, kindLabel } from "../../lib/entities";
import {
  autoProfilesQuery,
  benchQuery,
  combosQuery,
  modelsQuery,
  providersQuery,
  usageQuery,
} from "../../lib/queries";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { Pager } from "../../ui/Pager";
import type { Tone } from "../../ui/Pill";
import { Pill } from "../../ui/Pill";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { Segmented } from "../../ui/Segmented";
import { Empty, ErrorState, errorText, Skeleton } from "../../ui/States";
import { paginate } from "../accounts/filter";
import { AliasesPanel } from "./AliasesPanel";
import { AutoPanel } from "./AutoPanel";
import { BenchPanel } from "./BenchPanel";
import { CombosPanel } from "./CombosPanel";
import {
  type Capability,
  EMPTY_MODEL_VIEW,
  filterModels,
  type ModelView,
  providerTabs,
  syncSummary,
} from "./catalog";
import { type InspectorMode, ModelInspector } from "./ModelInspector";
import { PromptsPanel } from "./PromptsPanel";

const STATUS_TONE: Record<Model["status"], Tone> = {
  ok: "ok",
  limited: "warn",
  down: "bad",
  unknown: "neutral",
};

const STATUS_DOT: Record<Model["status"], string> = {
  ok: "bg-ok",
  limited: "bg-warn",
  down: "bg-bad",
  unknown: "bg-fg-3",
};

const STATUS_LABEL: Record<Model["status"], string> = {
  ok: "Ready",
  limited: "Rate-limited",
  down: "Not answering",
  unknown: "Unknown",
};

type SectionTab = "catalog" | "auto" | "combos" | "bench" | "aliases" | "prompts";

const MODELS_PAGE_SIZE = 12;

export function ModelsPage() {
  const models = useQuery(modelsQuery);
  const providers = useQuery(providersQuery);
  const autoProfiles = useQuery(autoProfilesQuery);
  const combos = useQuery(combosQuery);
  const benchRuns = useQuery(benchQuery());
  const usage = useQuery(usageQuery(30));
  const qc = useQueryClient();

  const [section, setSection] = useState<SectionTab>("catalog");
  const [newComboSignal, setNewComboSignal] = useState(0);
  const [view, setView] = useState<ModelView>(EMPTY_MODEL_VIEW);
  const [page, setPage] = useState(1);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [mobileSheet, setMobileSheet] = useState(false);
  const [mobileSearchOpen, setMobileSearchOpen] = useState(false);
  const [inspectorMode, setInspectorMode] = useState<InspectorMode>("test");
  const [testResults, setTestResults] = useState<Record<string, TestResult>>({});
  const [testingModel, setTestingModel] = useState<string | null>(null);
  const [testErrors, setTestErrors] = useState<Record<string, unknown>>({});

  const sync = useMutation({
    mutationFn: () => api.models.sync(),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["models"] });
      void qc.invalidateQueries({ queryKey: ["providers"] });
    },
  });

  const testMutation = useMutation({
    mutationFn: async (modelId: string) => {
      setTestingModel(modelId);
      setTestErrors((prev) => {
        if (!(modelId in prev)) return prev;
        const next = { ...prev };
        delete next[modelId];
        return next;
      });
      return api.models.test(modelId);
    },
    onSuccess: (res, modelId) => {
      setTestResults((prev) => ({ ...prev, [modelId]: res }));
    },
    onError: (err, modelId) => setTestErrors((prev) => ({ ...prev, [modelId]: err })),
    onSettled: () => setTestingModel(null),
  });

  const all = models.data ?? [];
  const filtered = filterModels(all, view);
  const current = paginate(filtered, page, MODELS_PAGE_SIZE);
  const tabs = providerTabs(all);

  const providerById = useMemo(() => new Map((providers.data ?? []).map((p) => [p.id, p])), [providers.data]);
  const providerDisplay = (id: string) => {
    const found = providerById.get(id);
    return found?.display || kindLabel(found?.kind ?? id);
  };
  const providerKind = (id: string) => providerById.get(id)?.kind ?? id;

  const usageByModel = useMemo(
    () => new Map((usage.data?.by_model ?? []).map((u) => [u.model, u])),
    [usage.data],
  );
  const benchByModel = useMemo(() => {
    const map = new Map<string, number>();
    for (const run of benchRuns.data ?? []) {
      const canonical = run.model.includes("/") ? run.model : `${run.provider}/${run.model}`;
      if (!map.has(canonical)) map.set(canonical, run.score_total);
    }
    return map;
  }, [benchRuns.data]);

  useEffect(() => {
    if (section !== "catalog") return;
    if (current.items.length > 0 && !current.items.some((m) => m.id === selectedId)) {
      setSelectedId(current.items[0]?.id ?? null);
    }
  }, [current.items, section, selectedId]);

  const selectedModel = current.items.find((m) => m.id === selectedId) ?? current.items[0] ?? null;

  const filterTabValue = section === "catalog" ? `prov:${view.provider}` : `sec:${section}`;
  const filterOptions = [
    { value: "prov:", label: "All", badge: all.length },
    ...tabs.map((t) => ({
      value: `prov:${t.provider}`,
      label: providerDisplay(t.provider),
      badge: t.count,
    })),
    { value: "sec:auto", label: "Auto", badge: autoProfiles.data?.length },
    { value: "sec:combos", label: "Combos", badge: combos.data?.length },
    { value: "sec:bench", label: "Bench" },
    { value: "sec:aliases", label: "Aliases" },
    { value: "sec:prompts", label: "Prompts" },
  ];

  function openNewCombo() {
    setSection("combos");
    setNewComboSignal((n) => n + 1);
  }

  function handleTabChange(val: string) {
    if (val.startsWith("prov:")) {
      setSection("catalog");
      setView((v) => ({ ...v, provider: val.slice(5) }));
      setPage(1);
    } else if (val.startsWith("sec:")) {
      setSection(val.slice(4) as SectionTab);
    }
  }

  function runTest(modelId: string) {
    setSelectedId(modelId);
    setInspectorMode("test");
    testMutation.mutate(modelId);
  }

  const headerActions = (
    <>
      <Button
        variant="secondary"
        onClick={() => sync.mutate()}
        disabled={sync.isPending}
        busy={sync.isPending}
        className="hidden sm:inline-flex"
      >
        <RefreshCw size={14} className={sync.isPending ? "animate-spin" : ""} />
        {sync.isPending ? "Syncing…" : "Sync catalog"}
      </Button>
      {section === "catalog" && (
        <>
          <Button
            variant="secondary"
            size="icon"
            onClick={() => setMobileSearchOpen((v) => !v)}
            aria-label="Search models"
            aria-expanded={mobileSearchOpen}
            className="sm:hidden"
          >
            <Search size={17} />
          </Button>
          <Button variant="primary" onClick={openNewCombo} className="hidden sm:inline-flex">
            <Plus size={15} />
            New combo
          </Button>
          <Button
            variant="primary"
            size="icon"
            onClick={openNewCombo}
            aria-label="New combo"
            className="sm:hidden"
          >
            <Plus size={17} />
          </Button>
        </>
      )}
    </>
  );

  return (
    <Page>
      <PageHeader title="Models" count={models.data ? all.length : undefined} actions={headerActions} />

      <div className="mb-4 flex min-w-0 flex-col gap-3 xl:flex-row xl:items-center xl:justify-between">
        <div className="hidden min-w-0 sm:block">
          <Segmented
            options={filterOptions}
            value={filterTabValue}
            onChange={handleTabChange}
            ariaLabel="Models views"
          />
        </div>

        <div
          className="flex w-full min-w-0 items-center gap-2 overflow-x-auto pr-6 pb-1 [mask-image:linear-gradient(to_right,black_88%,transparent)] sm:hidden"
          role="tablist"
          aria-label="Models views"
        >
          {filterOptions.map((opt) => {
            const active = opt.value === filterTabValue;
            return (
              <button
                key={opt.value}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => handleTabChange(opt.value)}
                className={`inline-flex h-8 shrink-0 items-center gap-1.5 rounded-full border px-3 text-xs whitespace-nowrap transition-colors ${
                  active ? "border-line-3 bg-line-2 font-semibold text-fg" : "border-line bg-panel text-fg-3"
                }`}
              >
                <span>{opt.label}</span>
                {opt.badge !== undefined && <span className="text-[11px] text-fg-3 num">{opt.badge}</span>}
              </button>
            );
          })}
        </div>

        {section === "catalog" && all.length > 0 && (
          <div
            className={`${
              mobileSearchOpen || view.search || view.capability ? "flex" : "hidden"
            } shrink-0 flex-col gap-2 sm:flex sm:flex-row sm:items-center`}
          >
            <label className="relative flex min-w-0 flex-1 items-center sm:w-[220px] sm:flex-none">
              <Search size={14} className="pointer-events-none absolute left-3 text-fg-3" />
              <span className="sr-only">Search models</span>
              <input
                type="search"
                value={view.search}
                onChange={(e) => {
                  setView((v) => ({ ...v, search: e.target.value }));
                  setPage(1);
                }}
                placeholder="Search models"
                className="h-[38px] w-full rounded-xl border border-line bg-panel pr-3 pl-9 text-[13px] placeholder:text-fg-3 focus:border-lime/50 focus:outline-none"
              />
            </label>
            <label className="sr-only" htmlFor="model-capability">
              Capability
            </label>
            <select
              id="model-capability"
              value={view.capability}
              onChange={(e) => {
                setView((v) => ({ ...v, capability: e.target.value as "" | Capability }));
                setPage(1);
              }}
              className="h-[38px] self-start rounded-xl border border-line bg-panel pl-3.5 pr-8 text-[13px] focus:border-lime/50 focus:outline-none"
            >
              <option value="">Any capability</option>
              <option value="tools">Tools</option>
              <option value="vision">Vision</option>
              <option value="reasoning">Reasoning</option>
            </select>
          </div>
        )}
      </div>

      {section === "auto" && <AutoPanel />}
      {section === "combos" && <CombosPanel openNewSignal={newComboSignal} />}
      {section === "bench" && <BenchPanel />}
      {section === "aliases" && <AliasesPanel />}
      {section === "prompts" && <PromptsPanel />}

      {section === "catalog" && (
        <>
          {sync.isSuccess && (
            <p role="status" className="mb-4 rounded-xl bg-ok/10 px-3 py-2 text-[13px] text-ok">
              Catalog synced: {syncSummary(sync.data)}.
            </p>
          )}
          {sync.isError && (
            <p role="alert" className="mb-4 rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
              Sync failed. {errorText(sync.error)}
            </p>
          )}

          {models.isPending && (
            <div className="flex flex-col gap-2" role="status" aria-label="Loading models">
              {[0, 1, 2, 3, 4, 5].map((i) => (
                <Skeleton key={i} className="h-14" />
              ))}
            </div>
          )}

          {models.isError && (
            <section className="panel">
              <ErrorState
                error={models.error}
                onRetry={() => models.refetch()}
                retrying={models.isFetching}
              />
            </section>
          )}

          {models.data && all.length === 0 && (
            <section className="panel">
              <Empty
                icon={<Boxes size={20} />}
                title="No models yet"
                action={
                  <Button variant="primary" size="sm" onClick={() => sync.mutate()} disabled={sync.isPending}>
                    Sync catalog
                  </Button>
                }
              >
                The catalog fills in from the providers enabled on this host.
              </Empty>
            </section>
          )}

          {all.length > 0 &&
            (filtered.length === 0 ? (
              <section className="panel">
                <Empty
                  icon={<FilterX size={20} />}
                  title="No models match"
                  action={
                    <Button
                      size="sm"
                      onClick={() => {
                        setView(EMPTY_MODEL_VIEW);
                        setPage(1);
                      }}
                    >
                      Clear filters
                    </Button>
                  }
                >
                  Try another provider, capability or search term.
                </Empty>
              </section>
            ) : (
              <div className="grid min-w-0 items-stretch gap-4 xl:grid-cols-[minmax(0,1fr)_340px]">
                <section
                  className="panel flex min-w-0 flex-col gap-1.5 p-2 sm:p-3"
                  aria-label="Model catalog"
                >
                  <div className="hidden grid-cols-[minmax(0,1fr)_72px] gap-3 px-3.5 py-2 text-xs text-fg-3 md:grid">
                    <div className="grid grid-cols-[minmax(0,2.6fr)_52px_104px_48px_56px_104px] gap-2.5">
                      <span>Model</span>
                      <span>Context</span>
                      <span>Capabilities</span>
                      <span>Bench</span>
                      <span>TTFT</span>
                      <span>Status</span>
                    </div>
                    <span className="sr-only">Action</span>
                  </div>
                  <ul className="flex min-w-0 flex-col gap-1">
                    {current.items.map((m) => {
                      const active = selectedModel?.id === m.id;
                      const caps = capLabels(m.caps);
                      const modelUsage = usageByModel.get(m.id);
                      const benchScore = benchByModel.get(m.id);
                      const isTesting = testingModel === m.id;

                      return (
                        <li
                          key={m.id}
                          aria-current={active ? "true" : undefined}
                          className={`flex min-w-0 items-center justify-between gap-3 rounded-[14px] border px-2.5 py-2 transition-colors md:grid md:grid-cols-[minmax(0,1fr)_72px] md:gap-3 md:px-3 ${
                            active
                              ? "border-transparent md:border-lime/25 md:bg-lime/[0.04]"
                              : "border-transparent hover:bg-panel-2/70"
                          }`}
                        >
                          <button
                            type="button"
                            onClick={() => {
                              setSelectedId(m.id);
                              if (window.innerWidth < 1280) setMobileSheet(true);
                            }}
                            className="flex min-w-0 flex-1 items-center gap-3 text-left md:grid md:grid-cols-[minmax(0,2.6fr)_52px_104px_48px_56px_104px] md:gap-2.5"
                          >
                            <div className="flex min-w-0 flex-1 items-center gap-3">
                              <ProviderLogo
                                kind={providerKind(m.provider)}
                                name={providerDisplay(m.provider)}
                                size={32}
                              />
                              <div className="min-w-0 flex-1">
                                <p className="flex items-center gap-1.5">
                                  <span className="truncate text-[14px] font-semibold text-fg">
                                    {m.display || m.upstream_id}
                                  </span>
                                  {m.new && <Badge tone="ok">New</Badge>}
                                  {m.gone && <Badge tone="bad">Gone</Badge>}
                                  {(m as ModelWithOverride).overridden && (
                                    <Badge tone="neutral">Overridden</Badge>
                                  )}
                                </p>
                                <p
                                  className="hidden truncate text-[11.5px] text-fg-3 md:block num"
                                  title={m.id}
                                >
                                  {m.id}
                                </p>
                                <p className="mt-0.5 flex items-center gap-1.5 text-xs text-fg-3 md:hidden">
                                  <span
                                    aria-hidden
                                    className={`size-1.5 shrink-0 rounded-full ${STATUS_DOT[m.status]}`}
                                  />
                                  <span>{STATUS_LABEL[m.status]}</span>
                                  {modelUsage?.ttft_p50_ms != null && (
                                    <span className="num">· {formatMs(modelUsage.ttft_p50_ms)}</span>
                                  )}
                                </p>
                              </div>
                            </div>

                            <span className="hidden text-[12.5px] text-fg-2 num md:block">
                              {formatContext(m.context)}
                            </span>

                            <div className="hidden flex-wrap items-center gap-1 md:flex">
                              {m.caps === null ||
                              (m.caps.tools === "unknown" &&
                                m.caps.vision === "unknown" &&
                                m.caps.reasoning === "unknown") ? (
                                <span className="text-xs text-fg-4">—</span>
                              ) : caps.length === 0 ? (
                                <span className="text-xs text-fg-3">text</span>
                              ) : (
                                caps.map((cap) => (
                                  <span
                                    key={cap}
                                    className="rounded-[7px] bg-raise px-1.5 py-0.5 text-[11px] font-medium text-fg-2"
                                  >
                                    {CAP_LABEL[cap] ?? cap}
                                  </span>
                                ))
                              )}
                            </div>

                            <span
                              className={`hidden text-xs font-medium num md:block ${
                                benchScore != null ? "text-lime" : "text-fg-4"
                              }`}
                            >
                              {benchScore != null ? Math.round(benchScore) : "—"}
                            </span>

                            <span className="hidden text-xs text-fg-2 num md:block">
                              {modelUsage?.ttft_p50_ms != null ? formatMs(modelUsage.ttft_p50_ms) : "—"}
                            </span>

                            <div className="hidden md:block">
                              <Pill tone={STATUS_TONE[m.status]}>{STATUS_LABEL[m.status]}</Pill>
                            </div>
                          </button>

                          <div className="flex shrink-0 items-center justify-end">
                            <button
                              type="button"
                              onClick={() => {
                                runTest(m.id);
                                if (window.innerWidth < 1280) setMobileSheet(true);
                              }}
                              disabled={isTesting}
                              className={`inline-flex h-[30px] items-center gap-1.5 rounded-[9px] px-2.5 text-xs font-semibold transition-colors disabled:opacity-50 ${
                                active
                                  ? "bg-raise text-fg hover:bg-line-2 md:bg-lime md:text-ink md:hover:bg-lime-hover"
                                  : "bg-raise text-fg hover:bg-line-2"
                              }`}
                            >
                              <Play size={11} />
                              {isTesting ? "…" : "Test"}
                            </button>
                          </div>
                        </li>
                      );
                    })}
                  </ul>
                  <div className="mt-auto border-t border-line px-2 pt-2">
                    <Pager
                      page={current.page}
                      pages={current.pages}
                      total={current.total}
                      pageSize={MODELS_PAGE_SIZE}
                      onPage={setPage}
                    />
                  </div>
                </section>

                <div className="hidden xl:flex xl:flex-col">
                  <ModelInspector
                    model={selectedModel}
                    usage={selectedModel ? usageByModel.get(selectedModel.id) : undefined}
                    models={all}
                    mode={inspectorMode}
                    onMode={setInspectorMode}
                    testResult={selectedModel ? (testResults[selectedModel.id] ?? null) : null}
                    testError={selectedModel ? (testErrors[selectedModel.id] ?? null) : null}
                    testing={selectedModel ? testingModel === selectedModel.id : false}
                    onRunTest={runTest}
                    onNewCombo={openNewCombo}
                    onClose={inspectorMode !== "test" ? () => setInspectorMode("test") : undefined}
                  />
                </div>
              </div>
            ))}
        </>
      )}

      <Dialog
        open={mobileSheet && selectedModel !== null}
        onClose={() => setMobileSheet(false)}
        title={selectedModel?.display || selectedModel?.upstream_id || "Model"}
        width={480}
      >
        {mobileSheet && selectedModel && (
          <ModelInspector
            model={selectedModel}
            usage={usageByModel.get(selectedModel.id)}
            models={all}
            mode={inspectorMode}
            onMode={setInspectorMode}
            testResult={testResults[selectedModel.id] ?? null}
            testError={testErrors[selectedModel.id] ?? null}
            testing={testingModel === selectedModel.id}
            onRunTest={runTest}
            onNewCombo={() => {
              setMobileSheet(false);
              openNewCombo();
            }}
          />
        )}
      </Dialog>
    </Page>
  );
}

function Badge({ tone, children }: { tone: "ok" | "bad" | "neutral"; children: ReactNode }) {
  const style =
    tone === "ok"
      ? "bg-lime/15 text-lime"
      : tone === "bad"
        ? "bg-bad/15 text-bad"
        : "border border-line-3 bg-raise text-fg-2";
  return (
    <span
      className={`shrink-0 rounded-full px-1.5 py-px text-[10px] font-semibold uppercase tracking-wide ${style}`}
    >
      {children}
    </span>
  );
}
