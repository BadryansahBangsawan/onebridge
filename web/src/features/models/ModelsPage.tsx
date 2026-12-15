import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Boxes, FilterX, Gauge, Play, RefreshCw, RotateCcw, Search, Trash2 } from "lucide-react";
import { type ReactNode, useEffect, useMemo, useState } from "react";
import { adminExtras, type ModelListingMode, type ModelWithOverride } from "../../lib/adminExtras";
import { api, type Model, type SystemPrompt } from "../../lib/api";
import { CAP_LABEL, capLabels, formatContext, formatMs, kindLabel } from "../../lib/entities";
import {
  accountsQuery,
  autoProfilesQuery,
  benchQuery,
  combosQuery,
  modelsQuery,
  providersQuery,
  systemPromptsQuery,
  usageQuery,
} from "../../lib/queries";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { Dialog } from "../../ui/Dialog";
import { AnimatePresence, easeOutExpo, motion, Reveal } from "../../ui/motion";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { Pager } from "../../ui/Pager";
import type { Tone } from "../../ui/Pill";
import { Pill } from "../../ui/Pill";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { Segmented, type SegmentOption } from "../../ui/Segmented";
import { Empty, ErrorState, errorText, Skeleton } from "../../ui/States";
import { useDiscardGuard } from "../../ui/useDiscardGuard";
import { useRouteDiscardGuard } from "../../ui/useRouteDiscardGuard";
import { paginate } from "../accounts/filter";
import { type ModelTestResult, modelsApi } from "./api";
import {
  type Capability,
  EMPTY_MODEL_VIEW,
  filterModels,
  healthText,
  MODEL_SORTS,
  type ModelSort,
  type ModelView,
  matchesState,
  modelState,
  providerTabs,
  type StateFilter,
  sortModels,
  syncSummary,
} from "./catalog";
import { type InspectorMode, ModelInspector } from "./ModelInspector";
import { RunBenchDialog } from "./RunBenchDialog";

const TONE_DOT: Record<Tone, string> = {
  ok: "bg-ok",
  warn: "bg-warn",
  bad: "bg-bad",
  neutral: "bg-fg-3",
};

const MODELS_PAGE_SIZE = 10;

const LISTING_OPTIONS: SegmentOption<ModelListingMode>[] = [
  { value: "stable", label: "Stable only" },
  { value: "all", label: "All working" },
];

export function ModelsPage() {
  const models = useQuery(modelsQuery);
  const providers = useQuery(providersQuery);
  const accounts = useQuery(accountsQuery);
  const autoProfiles = useQuery(autoProfilesQuery);
  const combos = useQuery(combosQuery);
  const benchRuns = useQuery(benchQuery());
  const prompts = useQuery(systemPromptsQuery());
  const usage = useQuery(usageQuery(30));
  const qc = useQueryClient();

  const [view, setView] = useState<ModelView>(EMPTY_MODEL_VIEW);
  const [sort, setSort] = useState<ModelSort>("");
  const [page, setPage] = useState(1);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [inspectorDismissed, setInspectorDismissed] = useState(false);
  const [mobileSheet, setMobileSheet] = useState(false);
  const [mobileSearchOpen, setMobileSearchOpen] = useState(false);
  const [benchDialogOpen, setBenchDialogOpen] = useState(false);
  const [benchQueued, setBenchQueued] = useState<number | null>(null);
  const [inspectorMode, setInspectorMode] = useState<InspectorMode>("test");
  const [promptDirty, setPromptDirty] = useState(false);
  const discard = useDiscardGuard(promptDirty);
  const routeDiscard = useRouteDiscardGuard(promptDirty);
  const [testResults, setTestResults] = useState<Record<string, ModelTestResult>>({});
  const [testingModel, setTestingModel] = useState<string | null>(null);
  const [testErrors, setTestErrors] = useState<Record<string, unknown>>({});
  const [removing, setRemoving] = useState<Model | null>(null);
  const [removingGone, setRemovingGone] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [checked, setChecked] = useState<ReadonlySet<string>>(() => new Set());
  const [removingChecked, setRemovingChecked] = useState(false);
  const listing = useQuery({ queryKey: ["model-listing"], queryFn: adminExtras.models.listing });

  const setListing = useMutation({
    mutationFn: adminExtras.models.setListing,
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["model-listing"] });
      refreshCatalog();
    },
  });

  const sync = useMutation({
    mutationFn: () => api.models.sync(),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["models"] });
      void qc.invalidateQueries({ queryKey: ["providers"] });
    },
  });

  function refreshCatalog() {
    void qc.invalidateQueries({ queryKey: ["models"] });
    void qc.invalidateQueries({ queryKey: ["providers"] });
  }

  const restore = useMutation({
    mutationFn: (m: Model) => adminExtras.models.restore(m.provider, m.upstream_id),
    onSuccess: (_, m) => {
      setNotice(`Restored ${m.id}. It is listed again once its health check passes.`);
      refreshCatalog();
    },
  });

  const restoreChecked = useMutation({
    mutationFn: (rows: Model[]) => adminExtras.models.restoreMany(rows),
    onSuccess: (restored) => {
      setNotice(
        restored === 1
          ? "Restored 1 model. It is listed again once its health check passes."
          : `Restored ${restored} models. They are listed again once their health check passes.`,
      );
      setChecked(new Set());
      refreshCatalog();
    },
  });

  const testMutation = useMutation({
    mutationFn: async ({
      modelId,
      account_id,
      prompt,
    }: {
      modelId: string;
      account_id?: string;
      prompt?: string;
    }) => {
      setTestingModel(modelId);
      setTestErrors((prev) => {
        if (!(modelId in prev)) return prev;
        const next = { ...prev };
        delete next[modelId];
        return next;
      });
      return modelsApi.test({
        model: modelId,
        ...(account_id ? { account_id } : {}),
        ...(prompt ? { prompt } : {}),
      });
    },
    onSuccess: (res, { modelId }) => {
      setTestResults((prev) => ({ ...prev, [modelId]: res }));
    },
    onError: (err, { modelId }) => setTestErrors((prev) => ({ ...prev, [modelId]: err })),
    onSettled: () => setTestingModel(null),
  });

  const all = models.data ?? [];
  const filtered = filterModels(all, view);
  const scoped = useMemo(() => all.filter((m) => matchesState(m, view.state)), [all, view.state]);
  const tabs = providerTabs(scoped);

  const kept = useMemo(() => all.filter((m) => !m.removed), [all]);
  const goneCount = useMemo(() => kept.filter((m) => m.gone).length, [kept]);
  const removedCount = all.length - kept.length;
  const stableCount = useMemo(() => kept.filter((m) => m.stable).length, [kept]);
  // The selection survives a filter change, but every action uses only what the view shows.
  const checkedInView = filtered.filter((m) => checked.has(m.id));
  const allChecked = filtered.length > 0 && checkedInView.length === filtered.length;
  const checkedCount = checkedInView.length;
  // What "Remove all gone" removes: the server takes a provider, not the search or capability.
  const goneInScope = kept.filter((m) => m.gone && (!view.provider || m.provider === view.provider)).length;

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
  const ttftByModel = useMemo(() => {
    const map = new Map<string, number>();
    for (const u of usage.data?.by_model ?? []) {
      if (u.ttft_p50_ms != null) map.set(u.model, u.ttft_p50_ms);
    }
    return map;
  }, [usage.data]);
  const sorted = sortModels(filtered, sort, { bench: benchByModel, ttft: ttftByModel });
  const current = paginate(sorted, page, MODELS_PAGE_SIZE);

  const promptByModel = useMemo(() => {
    const map = new Map<string, SystemPrompt>();
    for (const p of prompts.data ?? []) {
      if (p.target_kind === "model") {
        map.set(p.target, p);
      }
    }
    return map;
  }, [prompts.data]);

  useEffect(() => {
    if (inspectorDismissed) return;
    if (current.items.length > 0 && !current.items.some((m) => m.id === selectedId)) {
      setSelectedId(current.items[0]?.id ?? null);
    }
  }, [current.items, selectedId, inspectorDismissed]);

  const selectedModel = inspectorDismissed
    ? null
    : (current.items.find((m) => m.id === selectedId) ?? current.items[0] ?? null);

  const selectedAccounts = useMemo(() => {
    if (!selectedModel) return [];
    return (accounts.data ?? []).filter((a) => a.provider === selectedModel.provider);
  }, [accounts.data, selectedModel]);

  const filterOptions = [
    { value: "", label: "All", badge: scoped.length },
    ...tabs.map((t) => ({
      value: t.provider,
      label: providerDisplay(t.provider),
      badge: t.count,
    })),
  ];

  function handleProviderChange(val: string) {
    setView((v) => ({ ...v, provider: val }));
    setPage(1);
    setInspectorDismissed(false);
  }

  function toggleChecked(id: string) {
    setChecked((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  function toggleAllChecked() {
    setChecked(allChecked ? new Set() : new Set(filtered.map((m) => m.id)));
  }

  function changeInspectorMode(next: InspectorMode) {
    if (next === inspectorMode) return;
    discard.guard(() => {
      setPromptDirty(false);
      setInspectorMode(next);
    });
  }

  function openModel(m: Model) {
    const proceed = () => {
      setPromptDirty(false);
      setSelectedId(m.id);
      setInspectorDismissed(false);
      if (window.innerWidth < 1280) setMobileSheet(true);
    };
    if (m.id !== selectedModel?.id) discard.guard(proceed);
    else proceed();
  }

  function runTest(modelId: string, opts?: { account_id?: string; prompt?: string }) {
    const proceed = () => {
      setPromptDirty(false);
      setSelectedId(modelId);
      setInspectorDismissed(false);
      setInspectorMode("test");
      testMutation.mutate({ modelId, account_id: opts?.account_id, prompt: opts?.prompt });
    };
    if (modelId !== selectedModel?.id) discard.guard(proceed);
    else proceed();
  }

  const headerActions = (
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
      <Button
        variant="secondary"
        onClick={() => setBenchDialogOpen(true)}
        disabled={models.isPending}
        className="hidden sm:inline-flex"
      >
        <Gauge size={15} />
        Run bench
      </Button>
      <Button
        variant="secondary"
        size="icon"
        onClick={() => setBenchDialogOpen(true)}
        aria-label="Run bench"
        disabled={models.isPending}
        className="sm:hidden"
      >
        <Gauge size={16} />
      </Button>
      <Button
        variant="primary"
        onClick={() => sync.mutate()}
        disabled={sync.isPending}
        busy={sync.isPending}
        className="hidden sm:inline-flex"
      >
        <RefreshCw size={14} className={sync.isPending ? "animate-spin" : ""} />
        {sync.isPending ? "Syncing…" : "Sync catalog"}
      </Button>
      <Button
        variant="primary"
        size="icon"
        onClick={() => sync.mutate()}
        disabled={sync.isPending}
        busy={sync.isPending}
        aria-label="Sync catalog"
        className="sm:hidden"
      >
        <RefreshCw size={16} className={sync.isPending ? "animate-spin" : ""} />
      </Button>
    </>
  );

  return (
    <Page>
      <PageHeader title="Models" actions={headerActions} />

      <Reveal className="mb-4 flex min-w-0 flex-col gap-3 xl:flex-row xl:items-center xl:justify-between">
        <div className="hidden min-w-0 sm:block">
          <Segmented
            options={filterOptions}
            value={view.provider}
            onChange={handleProviderChange}
            ariaLabel="Filter models by provider"
          />
        </div>

        <div
          className="flex w-full min-w-0 items-center gap-2 overflow-x-auto pr-6 pb-1 [mask-image:linear-gradient(to_right,black_88%,transparent)] sm:hidden"
          role="tablist"
          aria-label="Filter models by provider"
        >
          {filterOptions.map((opt) => {
            const active = opt.value === view.provider;
            return (
              <button
                key={opt.value || "__all"}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => handleProviderChange(opt.value)}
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

        {all.length > 0 && (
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
                placeholder="Search model ID..."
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
            <label className="sr-only" htmlFor="model-state">
              Model state
            </label>
            <select
              id="model-state"
              value={view.state}
              onChange={(e) => {
                setView((v) => ({ ...v, state: e.target.value as StateFilter }));
                setPage(1);
              }}
              className="h-[38px] self-start rounded-xl border border-line bg-panel pl-3.5 pr-8 text-[13px] focus:border-lime/50 focus:outline-none"
            >
              <option value="">All models</option>
              <option value="stable">Stable ({stableCount})</option>
              <option value="gone">Gone ({goneCount})</option>
              <option value="removed">Removed ({removedCount})</option>
            </select>
          </div>
        )}
      </Reveal>

      {all.length > 0 && (
        <div className="mb-4 flex flex-wrap items-center gap-2.5">
          <span className="text-[13px] text-fg-2">Clients see</span>
          <Segmented
            size="sm"
            ariaLabel="Models clients see"
            options={LISTING_OPTIONS}
            value={listing.data?.mode ?? "stable"}
            onChange={(mode) => setListing.mutate(mode)}
          />
          {setListing.isError && (
            <span role="alert" className="text-[12.5px] text-bad">
              Not saved. {errorText(setListing.error)}
            </span>
          )}
          <label className="ml-auto flex items-center gap-2 text-[13px] text-fg-2">
            <span>Sort</span>
            <select
              aria-label="Sort models"
              value={sort}
              onChange={(e) => {
                setSort(e.target.value as ModelSort);
                setPage(1);
              }}
              className="h-[34px] rounded-[10px] border border-line bg-panel pr-8 pl-3 text-[13px] focus:border-lime/50 focus:outline-none"
            >
              {MODEL_SORTS.map((opt) => (
                <option key={opt.value} value={opt.value}>
                  {opt.label}
                </option>
              ))}
            </select>
          </label>
        </div>
      )}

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
      {benchQueued !== null && (
        <p role="status" className="mb-4 rounded-xl bg-ok/10 px-3 py-2 text-[13px] text-ok">
          Queued {benchQueued} benchmark {benchQueued === 1 ? "run" : "runs"}. Scores appear as runs finish.
        </p>
      )}
      {notice && (
        <p role="status" className="mb-4 rounded-xl bg-ok/10 px-3 py-2 text-[13px] text-ok">
          {notice}
        </p>
      )}
      {(restore.isError || restoreChecked.isError) && (
        <p role="alert" className="mb-4 rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
          Restore failed. {errorText(restore.error ?? restoreChecked.error)}
        </p>
      )}
      {view.state !== "removed" && goneInScope > 0 && (
        <div className="mb-4 flex flex-col gap-2 rounded-xl border border-line bg-panel-2/45 px-3.5 py-2.5 sm:flex-row sm:items-center sm:justify-between">
          <p className="text-[13px] text-fg-2">
            <span className="font-semibold text-fg num">{goneInScope}</span>{" "}
            {goneInScope === 1 ? "model is" : "models are"} gone: the upstream no longer offers{" "}
            {goneInScope === 1 ? "it" : "them"}.
          </p>
          <Button
            variant="danger"
            size="sm"
            onClick={() => setRemovingGone(true)}
            className="self-start sm:self-auto"
          >
            <Trash2 size={13} />
            Remove all gone ({goneInScope})
          </Button>
        </div>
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
          <ErrorState error={models.error} onRetry={() => models.refetch()} retrying={models.isFetching} />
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
        (filtered.length === 0 && view.state === "removed" && scoped.length === 0 ? (
          <section className="panel">
            <Empty
              icon={<RotateCcw size={20} />}
              title="Nothing removed"
              action={
                <Button
                  size="sm"
                  onClick={() => {
                    setView((v) => ({ ...v, state: "" }));
                    setPage(1);
                  }}
                >
                  Show all models
                </Button>
              }
            >
              Models you remove land here, ready to restore.
            </Empty>
          </section>
        ) : filtered.length === 0 ? (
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
          <div
            className={`grid min-w-0 items-stretch gap-4 ${
              selectedModel ? "xl:grid-cols-[minmax(0,1fr)_348px]" : "grid-cols-1"
            }`}
          >
            <section
              className="panel flex min-w-0 flex-col gap-1.5 p-2.5 sm:p-3.5"
              aria-label="Model catalog"
            >
              <div className="flex min-h-[36px] flex-wrap items-center justify-between gap-2 px-2.5 md:px-3">
                <div className="flex items-center gap-2.5 text-[13px] text-fg-2">
                  <input
                    type="checkbox"
                    checked={allChecked}
                    ref={(el) => {
                      if (el) el.indeterminate = checkedCount > 0 && !allChecked;
                    }}
                    onChange={toggleAllChecked}
                    aria-label={`Select all ${filtered.length} models in this view`}
                    className="size-4 cursor-pointer accent-lime"
                  />
                  {checkedCount > 0 ? (
                    <span className="font-semibold text-fg num">{checkedCount} selected</span>
                  ) : (
                    <span className="num">
                      {filtered.length} {filtered.length === 1 ? "model" : "models"}
                    </span>
                  )}
                </div>
                {checkedCount > 0 && (
                  <div className="flex items-center gap-1.5">
                    <Button variant="ghost" size="sm" onClick={() => setChecked(new Set())}>
                      Clear selection
                    </Button>
                    {view.state === "removed" ? (
                      <Button
                        size="sm"
                        onClick={() => restoreChecked.mutate(checkedInView)}
                        disabled={restoreChecked.isPending}
                        busy={restoreChecked.isPending}
                      >
                        <RotateCcw size={13} />
                        Restore selected
                      </Button>
                    ) : (
                      <Button variant="danger" size="sm" onClick={() => setRemovingChecked(true)}>
                        <Trash2 size={13} />
                        Remove selected
                      </Button>
                    )}
                  </div>
                )}
              </div>
              <div className="hidden grid-cols-[16px_minmax(0,1fr)_64px] gap-2 px-3 py-2 text-xs text-fg-3 md:grid">
                <span aria-hidden />
                <div className="grid grid-cols-[minmax(190px,2.4fr)_44px_126px_42px_50px_96px] gap-2">
                  <span>Model</span>
                  <span>Ctx</span>
                  <span>Capabilities</span>
                  <span>Bench</span>
                  <span>TTFT</span>
                  <span>Status</span>
                </div>
                <span className="text-right">Action</span>
              </div>
              <ul className="flex min-w-0 flex-col gap-1.5">
                {current.items.map((m, idx) => {
                  const active = selectedModel?.id === m.id;
                  const caps = capLabels(m.caps);
                  const modelUsage = usageByModel.get(m.id);
                  const benchScore = benchByModel.get(m.id);
                  const modelPrompt = promptByModel.get(m.id);
                  const isTesting = testingModel === m.id;
                  const { label: statusLabel, tone: statusTone } = modelState(m);

                  return (
                    <motion.li
                      key={m.id}
                      initial={{ opacity: 0, y: 6 }}
                      animate={{ opacity: 1, y: 0 }}
                      transition={{ duration: 0.25, delay: Math.min(idx * 0.025, 0.2), ease: easeOutExpo }}
                      aria-current={active ? "true" : undefined}
                      className={`flex min-w-0 items-center justify-between gap-2 rounded-[13px] border px-2.5 py-2 transition-colors md:grid md:grid-cols-[16px_minmax(0,1fr)_64px] md:gap-2 md:px-3 ${
                        active
                          ? "border-line bg-panel-2/70 md:border-lime/45 md:bg-lime/[0.05]"
                          : "border-line bg-panel-2/45 hover:border-line-2 hover:bg-panel-2"
                      } ${m.gone || m.removed ? "opacity-60" : ""}`}
                    >
                      <input
                        type="checkbox"
                        checked={checked.has(m.id)}
                        onChange={() => toggleChecked(m.id)}
                        aria-label={`Select ${m.id}`}
                        className="size-4 shrink-0 cursor-pointer accent-lime"
                      />
                      <button
                        type="button"
                        onClick={() => openModel(m)}
                        className="flex min-w-0 flex-1 items-center gap-2.5 text-left md:grid md:grid-cols-[minmax(190px,2.4fr)_44px_126px_42px_50px_96px] md:gap-2"
                      >
                        <div className="flex min-w-0 flex-1 items-center gap-3">
                          <ProviderLogo
                            kind={providerKind(m.provider)}
                            name={providerDisplay(m.provider)}
                            profile={providerById.get(m.provider)?.profile}
                            size={32}
                          />
                          <div className="min-w-0 flex-1">
                            <p className="flex items-center gap-1.5">
                              <span className="truncate text-[14px] font-semibold text-fg">
                                {m.display || m.upstream_id}
                              </span>
                              {modelPrompt?.enabled && <Badge tone="info">PROMPT</Badge>}
                              {m.stable && !m.removed && <Badge tone="ok">STABLE</Badge>}
                              {m.new && <Badge tone="ok">NEW</Badge>}
                              {m.gone && <Badge tone="bad">GONE</Badge>}
                              {m.listed === false && !m.gone && !m.removed && (
                                <span title={healthText(m)}>
                                  <Badge tone="neutral">HIDDEN</Badge>
                                </span>
                              )}
                              {(m as ModelWithOverride).overridden && (
                                <Badge tone="neutral">Overridden</Badge>
                              )}
                            </p>
                            <p
                              className="hidden truncate font-mono text-[11px] text-fg-3 md:block num"
                              title={m.id}
                            >
                              {m.id}
                            </p>
                            <p className="mt-0.5 flex items-center gap-1.5 text-xs text-fg-3 md:hidden">
                              <span
                                aria-hidden
                                className={`size-1.5 shrink-0 rounded-full ${TONE_DOT[statusTone]}`}
                              />
                              <span>{statusLabel}</span>
                              {modelUsage?.ttft_p50_ms != null && (
                                <span className="num">· {formatMs(modelUsage.ttft_p50_ms)}</span>
                              )}
                            </p>
                          </div>
                        </div>

                        <span className="hidden text-[12.5px] text-fg-2 num md:block">
                          {formatContext(m.context)}
                        </span>

                        <div className="hidden flex-nowrap items-center gap-1 overflow-hidden md:flex">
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
                          className={`hidden text-[13px] font-semibold num md:block ${
                            benchScore == null ? "text-fg-4" : benchScore >= 86 ? "text-lime" : "text-fg"
                          }`}
                        >
                          {benchScore != null ? Math.round(benchScore) : "—"}
                        </span>

                        <span className="hidden text-xs text-fg-2 num md:block">
                          {modelUsage?.ttft_p50_ms != null ? formatMs(modelUsage.ttft_p50_ms) : "—"}
                        </span>

                        <div className="hidden md:block">
                          <Pill tone={statusTone}>{statusLabel}</Pill>
                        </div>
                      </button>

                      <div className="flex shrink-0 items-center justify-end">
                        {m.removed ? (
                          <button
                            type="button"
                            onClick={() => restore.mutate(m)}
                            disabled={restore.isPending}
                            aria-label={`Restore ${m.display || m.upstream_id}`}
                            className="inline-flex h-[30px] items-center gap-1.5 rounded-[9px] border border-line-2 bg-panel px-2.5 text-xs font-semibold text-fg-2 transition-colors hover:bg-raise hover:text-fg disabled:opacity-50"
                          >
                            <RotateCcw size={11} />
                            {restore.isPending && restore.variables?.id === m.id ? "…" : "Restore"}
                          </button>
                        ) : (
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
                                : "border border-line-2 bg-panel text-fg-2 hover:bg-raise hover:text-fg"
                            }`}
                          >
                            <Play size={11} />
                            {isTesting ? "…" : "Test"}
                          </button>
                        )}
                      </div>
                    </motion.li>
                  );
                })}
              </ul>
              <div className="mt-auto border-t border-line px-1 pt-2.5">
                <Pager
                  page={current.page}
                  pages={current.pages}
                  total={current.total}
                  pageSize={MODELS_PAGE_SIZE}
                  onPage={setPage}
                />
              </div>
            </section>

            <AnimatePresence initial={false}>
              {selectedModel && (
                <motion.div
                  key="desktop-inspector"
                  initial={{ opacity: 0, x: 16 }}
                  animate={{ opacity: 1, x: 0 }}
                  exit={{ opacity: 0, x: 16 }}
                  transition={{ duration: 0.25, ease: easeOutExpo }}
                  className="hidden xl:flex xl:flex-col"
                >
                  <ModelInspector
                    model={selectedModel}
                    providerDisplay={providerDisplay(selectedModel.provider)}
                    providerKind={providerKind(selectedModel.provider)}
                    providerStrategy={providerById.get(selectedModel.provider)?.strategy}
                    accounts={selectedAccounts}
                    usage={usageByModel.get(selectedModel.id)}
                    activePrompt={promptByModel.get(selectedModel.id) ?? null}
                    combos={combos.data ?? []}
                    autoProfiles={autoProfiles.data ?? []}
                    mode={inspectorMode}
                    onMode={changeInspectorMode}
                    onPromptDirtyChange={setPromptDirty}
                    testResult={testResults[selectedModel.id] ?? null}
                    testError={testErrors[selectedModel.id] ?? null}
                    testing={testingModel === selectedModel.id}
                    onRunTest={runTest}
                    onClose={() =>
                      discard.guard(() => {
                        setPromptDirty(false);
                        setInspectorDismissed(true);
                      })
                    }
                    onRemove={() => setRemoving(selectedModel)}
                    onRestore={() => restore.mutate(selectedModel)}
                    restoring={restore.isPending}
                  />
                </motion.div>
              )}
            </AnimatePresence>
          </div>
        ))}

      <RunBenchDialog
        key={benchDialogOpen ? "open" : "closed"}
        open={benchDialogOpen}
        onClose={() => setBenchDialogOpen(false)}
        models={all}
        providers={providers.data ?? []}
        initialModel={selectedModel?.id ?? ""}
        onQueued={(n) => setBenchQueued(n)}
      />

      <Dialog
        open={mobileSheet && selectedModel !== null}
        onClose={() =>
          discard.guard(() => {
            setPromptDirty(false);
            setMobileSheet(false);
          })
        }
        title={selectedModel?.display || selectedModel?.upstream_id || "Model"}
        width={480}
      >
        {mobileSheet && selectedModel && (
          <ModelInspector
            model={selectedModel}
            providerDisplay={providerDisplay(selectedModel.provider)}
            providerKind={providerKind(selectedModel.provider)}
            providerStrategy={providerById.get(selectedModel.provider)?.strategy}
            accounts={selectedAccounts}
            usage={usageByModel.get(selectedModel.id)}
            activePrompt={promptByModel.get(selectedModel.id) ?? null}
            combos={combos.data ?? []}
            autoProfiles={autoProfiles.data ?? []}
            mode={inspectorMode}
            onMode={changeInspectorMode}
            onPromptDirtyChange={setPromptDirty}
            testResult={testResults[selectedModel.id] ?? null}
            testError={testErrors[selectedModel.id] ?? null}
            testing={testingModel === selectedModel.id}
            onRunTest={runTest}
            onRemove={() => {
              // One modal at a time: the sheet closes before the confirmation opens.
              setMobileSheet(false);
              setRemoving(selectedModel);
            }}
            onRestore={() => restore.mutate(selectedModel)}
            restoring={restore.isPending}
          />
        )}
      </Dialog>

      {discard.dialog}
      {routeDiscard}

      <ConfirmDialog
        open={removing !== null}
        onClose={() => setRemoving(null)}
        title="Remove model?"
        body={
          <>
            <span className="font-mono text-[12.5px] font-semibold break-all text-fg num">
              {removing?.id}
            </span>{" "}
            leaves <span className="font-mono text-[12.5px]">/v1/models</span> and routing. A catalog sync
            will not bring it back; restore it from the Removed filter.
          </>
        }
        confirmLabel="Remove model"
        onConfirm={async () => {
          if (!removing) return;
          await adminExtras.models.remove(removing.provider, removing.upstream_id);
          setNotice(`Removed ${removing.id}. Restore it from the Removed filter.`);
          refreshCatalog();
        }}
      />

      <ConfirmDialog
        open={removingChecked}
        onClose={() => setRemovingChecked(false)}
        title={`Remove ${checkedCount} ${checkedCount === 1 ? "model" : "models"}?`}
        body={
          <>
            {checkedCount === 1 ? "It leaves" : "They leave"}{" "}
            <span className="font-mono text-[12.5px]">/v1/models</span> and routing. A catalog sync will not
            bring {checkedCount === 1 ? "it" : "them"} back; restore {checkedCount === 1 ? "it" : "them"} from
            the Removed filter.
          </>
        }
        confirmLabel={`Remove ${checkedCount} ${checkedCount === 1 ? "model" : "models"}`}
        onConfirm={async () => {
          const removed = await adminExtras.models.removeMany(checkedInView);
          setNotice(
            removed === 1
              ? "Removed 1 model. Restore it from the Removed filter."
              : `Removed ${removed} models. Restore them from the Removed filter.`,
          );
          setChecked(new Set());
          refreshCatalog();
        }}
      />

      <ConfirmDialog
        open={removingGone}
        onClose={() => setRemovingGone(false)}
        title={`Remove ${goneInScope} gone ${goneInScope === 1 ? "model" : "models"}?`}
        body={
          <>
            The upstream no longer offers {goneInScope === 1 ? "it" : "them"}. Removed models leave this list,
            and a catalog sync will not bring them back. You can restore any of them from the Removed filter.
          </>
        }
        confirmLabel={`Remove ${goneInScope} ${goneInScope === 1 ? "model" : "models"}`}
        onConfirm={async () => {
          const res = await adminExtras.models.removeGone(view.provider || undefined);
          setNotice(`Removed ${res.removed} gone ${res.removed === 1 ? "model" : "models"}.`);
          refreshCatalog();
        }}
      />
    </Page>
  );
}

function Badge({ tone, children }: { tone: "ok" | "bad" | "neutral" | "info"; children: ReactNode }) {
  const style =
    tone === "ok"
      ? "bg-lime/15 text-lime"
      : tone === "bad"
        ? "bg-bad/15 text-bad"
        : tone === "info"
          ? "bg-[#60a5fa]/15 text-[#60a5fa]"
          : "border border-line-3 bg-raise text-fg-2";
  return (
    <span
      className={`shrink-0 rounded-full px-1.5 py-px text-[10px] font-semibold uppercase tracking-wide ${style}`}
    >
      {children}
    </span>
  );
}
