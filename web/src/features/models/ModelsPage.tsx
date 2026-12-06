import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Boxes,
  BrainCircuit,
  FileText,
  FilterX,
  FlaskConical,
  ListOrdered,
  MessageSquareText,
  RefreshCw,
  Route,
  Search,
} from "lucide-react";
import { type ReactNode, useState } from "react";
import { api, type Model } from "../../lib/api";
import { CAP_LABEL, capLabels, formatContext, kindLabel } from "../../lib/entities";
import { modelsQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import type { Tone } from "../../ui/Pill";
import { Pill } from "../../ui/Pill";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { Empty, ErrorState, errorText, Skeleton } from "../../ui/States";
import { TestPanel } from "../../ui/TestPanel";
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
import { ModelPrompt } from "./ModelPrompt";
import { PromptsPanel } from "./PromptsPanel";

const STATUS_TONE: Record<Model["status"], Tone> = {
  ok: "ok",
  limited: "warn",
  down: "bad",
  unknown: "neutral",
};

const STATUS_LABEL: Record<Model["status"], string> = {
  ok: "OK",
  limited: "Limited",
  down: "Down",
  unknown: "Unknown",
};

type TopTab = "catalog" | "auto" | "bench" | "combos" | "aliases" | "prompts";

const TOP_TABS: { value: TopTab; label: string; icon: typeof Boxes }[] = [
  { value: "catalog", label: "Catalog", icon: Boxes },
  { value: "auto", label: "Auto", icon: BrainCircuit },
  { value: "bench", label: "Bench", icon: FlaskConical },
  { value: "combos", label: "Combos", icon: ListOrdered },
  { value: "aliases", label: "Aliases", icon: Route },
  { value: "prompts", label: "System prompts", icon: FileText },
];

export function ModelsPage() {
  const models = useQuery(modelsQuery);
  const qc = useQueryClient();
  const [view, setView] = useState<ModelView>(EMPTY_MODEL_VIEW);
  const [tab, setTab] = useState<TopTab>("catalog");

  const sync = useMutation({
    mutationFn: () => api.models.sync(),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["models"] });
      void qc.invalidateQueries({ queryKey: ["providers"] });
    },
  });

  const all = models.data ?? [];
  const filtered = filterModels(all, view);
  const tabs = providerTabs(all);

  return (
    <Page>
      <PageHeader
        title="Models"
        badge={
          tab === "catalog" && models.data ? (
            <span className="text-[15px] text-fg-3 num">{all.length}</span>
          ) : undefined
        }
        actions={
          tab === "catalog" ? (
            <Button size="sm" onClick={() => sync.mutate()} disabled={sync.isPending} busy={sync.isPending}>
              <RefreshCw size={14} className={sync.isPending ? "animate-spin" : ""} />
              {sync.isPending ? "Syncing…" : "Sync catalog"}
            </Button>
          ) : undefined
        }
      />

      <div
        className="mb-5 flex items-center gap-1 overflow-x-auto rounded-[13px] border border-line bg-panel p-1"
        role="tablist"
        aria-label="Models sections"
      >
        {TOP_TABS.map((t) => (
          <button
            key={t.value}
            type="button"
            role="tab"
            aria-selected={tab === t.value}
            onClick={() => setTab(t.value)}
            className={`inline-flex h-[34px] shrink-0 items-center gap-1.5 rounded-[9px] px-3 text-[13px] whitespace-nowrap transition-colors ${
              tab === t.value ? "bg-raise font-semibold text-fg" : "font-medium text-fg-3 hover:text-fg"
            }`}
          >
            <t.icon size={14} />
            {t.label}
          </button>
        ))}
      </div>

      {tab === "auto" && <AutoPanel />}
      {tab === "bench" && <BenchPanel />}
      {tab === "combos" && <CombosPanel />}
      {tab === "aliases" && <AliasesPanel />}
      {tab === "prompts" && <PromptsPanel />}

      {tab === "catalog" && (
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
                    onClick={() => setView((v) => ({ ...v, provider: "" }))}
                    label="All"
                    count={all.length}
                  />
                  {tabs.map((t) => (
                    <Tab
                      key={t.provider}
                      active={view.provider === t.provider}
                      onClick={() => setView((v) => ({ ...v, provider: t.provider }))}
                      label={kindLabel(t.provider)}
                      count={t.count}
                    />
                  ))}
                </div>
                <div className="flex flex-col gap-2 sm:flex-row sm:items-center">
                  <label className="relative flex min-w-0 flex-1 items-center sm:max-w-[300px]">
                    <Search size={15} className="pointer-events-none absolute left-3 text-fg-3" />
                    <span className="sr-only">Search models</span>
                    <input
                      type="search"
                      value={view.search}
                      onChange={(e) => setView((v) => ({ ...v, search: e.target.value }))}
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
                    onChange={(e) =>
                      setView((v) => ({ ...v, capability: e.target.value as "" | Capability }))
                    }
                    className="h-[38px] self-start rounded-xl border border-line bg-panel px-3 text-[13px] focus:border-lime/50 focus:outline-none"
                  >
                    <option value="">Any capability</option>
                    <option value="tools">Tools</option>
                    <option value="vision">Vision</option>
                    <option value="reasoning">Reasoning</option>
                  </select>
                </div>
              </div>

              {filtered.length === 0 ? (
                <section className="panel">
                  <Empty
                    icon={<FilterX size={20} />}
                    title="No models match"
                    action={
                      <Button size="sm" onClick={() => setView(EMPTY_MODEL_VIEW)}>
                        Clear filters
                      </Button>
                    }
                  >
                    Try another provider, capability or search term.
                  </Empty>
                </section>
              ) : (
                <section className="panel overflow-hidden" aria-label="Model catalog">
                  <div className="hidden grid-cols-[minmax(0,2fr)_70px_170px_70px_100px_74px] gap-3 border-b border-line px-5 py-3 text-xs text-fg-3 md:grid">
                    <span>Model</span>
                    <span>Context</span>
                    <span>Capabilities</span>
                    <span>Status</span>
                    <span>Last seen</span>
                    <span className="text-right">Test</span>
                  </div>
                  <ul>
                    {filtered.map((m) => (
                      <ModelRow key={m.id} model={m} />
                    ))}
                  </ul>
                </section>
              )}
            </>
          )}
        </>
      )}
    </Page>
  );
}

function ModelRow({ model: m }: { model: Model }) {
  const [panel, setPanel] = useState<"test" | "prompt" | null>(null);
  const test = useMutation({
    mutationFn: () => api.models.test(m.id),
    onSuccess: () => setPanel("test"),
  });
  const caps = capLabels(m.caps);

  return (
    <li className="border-b border-line/70 px-5 py-3 last:border-b-0 hover:bg-panel-2/60">
      <div className="grid gap-3 md:grid-cols-[minmax(0,2fr)_70px_170px_70px_100px_74px] md:items-center">
        <div className="flex min-w-0 items-center gap-2.5">
          <ProviderLogo kind={m.provider} name={kindLabel(m.provider)} size={30} />
          <div className="min-w-0">
            <p className="flex items-center gap-2">
              <span className="truncate text-sm font-semibold">{m.display || m.upstream_id}</span>
              {m.new && <Badge tone="ok">New</Badge>}
              {m.gone && <Badge tone="bad">Gone</Badge>}
            </p>
            <p className="truncate text-xs text-fg-3 num" title={m.id}>
              {m.id}
            </p>
          </div>
        </div>
        <span className="text-[13px] text-fg-2 num md:text-left">
          <span className="mr-1.5 text-fg-3 md:hidden">Context</span>
          {formatContext(m.context)}
        </span>
        <div className="flex flex-wrap items-center gap-1">
          {m.caps === null ? (
            <span className="text-xs text-fg-3 italic">unknown</span>
          ) : caps.length === 0 ? (
            <span className="text-xs text-fg-3">text only</span>
          ) : (
            caps.map((cap) => (
              <span
                key={cap}
                className="rounded-[7px] bg-raise px-2 py-0.5 text-[11px] font-medium text-fg-2"
              >
                {CAP_LABEL[cap] ?? cap}
              </span>
            ))
          )}
        </div>
        <div>
          <Pill tone={STATUS_TONE[m.status]}>{STATUS_LABEL[m.status]}</Pill>
        </div>
        <span className="text-xs text-fg-3 num">
          <span className="mr-1.5 md:hidden">Last seen</span>
          {new Date(m.last_seen_ms).toLocaleDateString()}
        </span>
        <div className="flex items-center gap-1.5 md:justify-end">
          <Button
            size="sm"
            onClick={() => {
              setPanel("test");
              test.mutate();
            }}
            disabled={test.isPending}
            busy={test.isPending}
          >
            {test.isPending ? "Testing…" : "Test"}
          </Button>
          <Button
            size="sm"
            variant={panel === "prompt" ? "secondary" : "ghost"}
            aria-label={`System prompt for ${m.id}`}
            aria-pressed={panel === "prompt"}
            title="System prompt"
            onClick={() => setPanel(panel === "prompt" ? null : "prompt")}
          >
            <MessageSquareText size={14} />
          </Button>
        </div>
      </div>
      {test.isError && (
        <p role="alert" className="mt-2 rounded-xl bg-bad/10 px-3 py-2 text-xs text-bad">
          {errorText(test.error)}
        </p>
      )}
      {panel === "test" && (test.data || test.isError) && (
        <div className="mt-2">
          <TestPanel result={test.data ?? null} />
        </div>
      )}
      {panel === "prompt" && (
        <div className="mt-2">
          <ModelPrompt modelId={m.id} />
        </div>
      )}
    </li>
  );
}

function Badge({ tone, children }: { tone: "ok" | "bad"; children: ReactNode }) {
  return (
    <span
      className={`shrink-0 rounded-full px-1.5 py-px text-[10px] font-semibold uppercase tracking-wide ${
        tone === "ok" ? "bg-lime/15 text-lime" : "bg-bad/15 text-bad"
      }`}
    >
      {children}
    </span>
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
