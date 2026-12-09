import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowDown,
  ArrowLeft,
  ArrowUp,
  Boxes,
  Check,
  Cookie,
  LogIn,
  Pause,
  Play,
  RefreshCw,
  RotateCcw,
  Search,
  Trash2,
  X,
} from "lucide-react";
import { type ReactNode, useEffect, useMemo, useState } from "react";
import { type Account, api } from "../../lib/api";
import { accountTitle, kindLabel } from "../../lib/entities";
import { isLoginFlowKind } from "../../lib/providerHealth";
import { egressRoutesQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { Field, Select } from "../../ui/Fields";
import { ErrorState, errorText, Skeleton } from "../../ui/States";
import { Toggle } from "../../ui/Toggle";

function readAccountModels(account: Account | null): string[] {
  const raw = account?.details.models;
  if (!Array.isArray(raw)) return [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const item of raw) {
    if (typeof item !== "string") continue;
    const trimmed = item.trim();
    const id = trimmed.startsWith("commandcode/") ? trimmed.slice("commandcode/".length) : trimmed;
    if (id && !seen.has(id)) {
      seen.add(id);
      out.push(id);
    }
  }
  return out;
}

export function AccountActionsDialog({
  account,
  providerKind,
  onClose,
  onDelete,
  onRelogin,
}: {
  account: Account | null;
  providerKind?: string;
  onClose: () => void;
  onDelete: (account: Account) => void;
  onRelogin?: (account: Account) => void;
}) {
  const qc = useQueryClient();
  const a = account;
  const kind = a ? (providerKind ?? a.provider) : "";
  const [choosingModels, setChoosingModels] = useState(false);
  const [selectedModels, setSelectedModels] = useState<string[]>([]);
  const [modelSearch, setModelSearch] = useState("");
  const [autoAdChecked, setAutoAdChecked] = useState(Boolean(a?.details.auto_ad));
  const [selectedRoute, setSelectedRoute] = useState<string>(a?.egress_route ?? "");
  const [statusNotice, setStatusNotice] = useState<string | null>(null);

  const refresh = () => {
    void qc.invalidateQueries({ queryKey: ["accounts"] });
    void qc.invalidateQueries({ queryKey: ["providers"] });
    void qc.invalidateQueries({ queryKey: ["models"] });
    void qc.invalidateQueries({ queryKey: ["overview"] });
    void qc.invalidateQueries({ queryKey: ["egress-routes"] });
  };

  const egressRoutes = useQuery({
    ...egressRoutesQuery,
    enabled: Boolean(a && !choosingModels),
    retry: false,
  });

  const catalog = useQuery({
    queryKey: ["models", "commandcode"],
    queryFn: () => api.models.list("commandcode"),
    enabled: Boolean(a && a.provider === "commandcode" && choosingModels),
  });

  const patch = useMutation({
    mutationFn: (body: Parameters<typeof api.accounts.update>[1]) => {
      if (!a) throw new Error("no account");
      return api.accounts.update(a.id, body);
    },
    onSuccess: () => {
      refresh();
      onClose();
    },
  });
  const saveModels = useMutation({
    mutationFn: (models: string[]) => {
      if (!a) throw new Error("no account");
      return api.accounts.update(a.id, { models });
    },
    onSuccess: () => {
      setStatusNotice("Models updated.");
      refresh();
    },
  });
  const toggleAutoAd = useMutation({
    mutationFn: (next: boolean) => {
      if (!a) throw new Error("no account");
      return api.accounts.update(a.id, { auto_ad: next });
    },
    onSuccess: (_updated, next) => {
      setAutoAdChecked(next);
      setStatusNotice(next ? "Report ads turned on." : "Report ads turned off.");
      refresh();
    },
  });
  const probe = useMutation({
    mutationFn: () => api.accounts.probe(a?.id ?? ""),
    onSuccess: () => {
      setStatusNotice("Quota and models refreshed.");
      refresh();
    },
  });
  const rotate = useMutation({
    mutationFn: () => api.accounts.rotate(a?.id ?? ""),
    onSuccess: () => {
      setStatusNotice("Cookies rotated.");
      refresh();
    },
  });
  const saveRoute = useMutation({
    mutationFn: (nextRoute: string) => {
      if (!a) throw new Error("no account");
      return api.accounts.update(a.id, { egress_route: nextRoute || null });
    },
    onSuccess: (_updated, nextRoute) => {
      setSelectedRoute(nextRoute);
      setStatusNotice(nextRoute ? "Route updated." : "Using provider default route.");
      refresh();
    },
    onError: () => {
      setSelectedRoute(a?.egress_route ?? "");
    },
  });
  const reset = useMutation({
    mutationFn: () => api.accounts.resetSession(a?.id ?? ""),
    onSuccess: () => {
      setStatusNotice("Session reset.");
      refresh();
    },
  });

  const accountId = a?.id;
  // biome-ignore lint/correctness/useExhaustiveDependencies: reset local state and mutations only when the target account changes
  useEffect(() => {
    setChoosingModels(false);
    setSelectedModels(readAccountModels(a));
    setModelSearch("");
    setAutoAdChecked(Boolean(a?.details.auto_ad));
    setSelectedRoute(a?.egress_route ?? "");
    setStatusNotice(null);
    patch.reset();
    saveModels.reset();
    toggleAutoAd.reset();
    saveRoute.reset();
    probe.reset();
    rotate.reset();
    reset.reset();
  }, [accountId]);

  const rawAutoAd = a?.details.auto_ad;
  useEffect(() => {
    if (typeof rawAutoAd === "boolean") setAutoAdChecked(rawAutoAd);
  }, [rawAutoAd]);

  const rawRoute = a?.egress_route ?? "";
  useEffect(() => {
    setSelectedRoute(rawRoute);
  }, [rawRoute]);

  const pending =
    patch.isPending ||
    saveModels.isPending ||
    toggleAutoAd.isPending ||
    saveRoute.isPending ||
    probe.isPending ||
    rotate.isPending ||
    reset.isPending;
  const paused = a?.status === "paused";
  const quarantined = a?.status === "quarantined";
  const initialModelCount = readAccountModels(a).length;

  const catalogItems = catalog.data ?? [];
  const catalogIds = useMemo(() => new Set(catalogItems.map((m) => m.upstream_id)), [catalogItems]);
  const extraSelected = useMemo(
    () => selectedModels.filter((id) => !catalogIds.has(id)),
    [selectedModels, catalogIds],
  );
  const filteredCatalog = useMemo(() => {
    const q = modelSearch.trim().toLowerCase();
    if (!q) return catalogItems;
    return catalogItems.filter(
      (m) =>
        m.upstream_id.toLowerCase().includes(q) ||
        (m.display?.toLowerCase().includes(q) ?? false) ||
        m.id.toLowerCase().includes(q),
    );
  }, [catalogItems, modelSearch]);

  function openModels() {
    setSelectedModels(readAccountModels(a));
    setModelSearch("");
    setStatusNotice(null);
    saveModels.reset();
    setChoosingModels(true);
  }

  function toggleModel(id: string) {
    setSelectedModels((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
  }

  function selectAllModels() {
    const allIds = catalogItems.filter((m) => !m.gone).map((m) => m.upstream_id);
    setSelectedModels(allIds);
  }

  const action = (label: string, icon: ReactNode, run: () => void, extra = "", trailing?: ReactNode) => (
    <Button variant="ghost" className={`justify-start ${extra}`} onClick={run} disabled={pending}>
      {icon}
      <span className="flex-1 text-left">{label}</span>
      {trailing}
    </Button>
  );

  const activeError =
    patch.error ??
    saveModels.error ??
    toggleAutoAd.error ??
    saveRoute.error ??
    probe.error ??
    rotate.error ??
    reset.error;

  const routeOptions = useMemo(() => {
    const routes = egressRoutes.data ?? [];
    const seen = new Set<string>(["direct"]);
    const directLabel = routes.find((r) => r.id === "direct")?.name || "Direct";
    const opts: { id: string; label: string }[] = [
      { id: "", label: "Provider default" },
      { id: "direct", label: directLabel },
    ];
    for (const r of routes) {
      if (seen.has(r.id)) continue;
      seen.add(r.id);
      opts.push({ id: r.id, label: r.name });
    }
    if (selectedRoute && !seen.has(selectedRoute)) {
      opts.push({ id: selectedRoute, label: selectedRoute });
    }
    return opts;
  }, [egressRoutes.data, selectedRoute]);

  return (
    <Dialog
      open={a !== null}
      onClose={onClose}
      title={a ? (choosingModels ? `Choose models · ${accountTitle(a)}` : accountTitle(a)) : "Account"}
      width={choosingModels ? 520 : 440}
      footerLeft={
        choosingModels ? (
          <Button
            variant="ghost"
            onClick={() => {
              setChoosingModels(false);
              saveModels.reset();
            }}
            disabled={saveModels.isPending}
          >
            <ArrowLeft size={14} />
            Back
          </Button>
        ) : undefined
      }
      footer={
        choosingModels ? (
          <>
            <Button variant="ghost" onClick={onClose} disabled={saveModels.isPending}>
              Close
            </Button>
            <Button
              variant="primary"
              onClick={() => {
                setStatusNotice(null);
                saveModels.mutate(selectedModels);
              }}
              disabled={saveModels.isPending || catalog.isPending}
              busy={saveModels.isPending}
            >
              {saveModels.isPending ? "Saving…" : "Save models"}
            </Button>
          </>
        ) : (
          <Button variant="ghost" onClick={onClose}>
            Close
          </Button>
        )
      }
    >
      {a && choosingModels && (
        <div className="flex flex-col gap-3">
          {catalog.isPending && (
            <div className="flex flex-col gap-2" role="status" aria-label="Loading Command Code catalog">
              {[0, 1, 2, 3].map((i) => (
                <Skeleton key={i} className="h-11" />
              ))}
            </div>
          )}

          {catalog.isError && (
            <ErrorState
              error={catalog.error}
              onRetry={() => void catalog.refetch()}
              retrying={catalog.isFetching}
            />
          )}

          {catalog.data && catalogItems.length === 0 && (
            <p className="rounded-xl border border-line-2 bg-panel-2 px-3.5 py-4 text-[13px] text-fg-2">
              No Command Code models in the catalog yet. Sync the catalog from Models first.
            </p>
          )}

          {catalog.data && catalogItems.length > 0 && (
            <>
              <div className="flex items-center gap-2">
                <label className="relative flex min-w-0 flex-1 items-center">
                  <Search size={14} className="pointer-events-none absolute left-3 text-fg-3" />
                  <span className="sr-only">Filter Command Code models</span>
                  <input
                    type="search"
                    value={modelSearch}
                    onChange={(e) => setModelSearch(e.target.value)}
                    placeholder="Filter models…"
                    className="h-9 w-full rounded-xl border border-line bg-panel-2 pr-8 pl-9 text-[13px] placeholder:text-fg-3 focus:border-lime/50 focus:outline-none"
                  />
                  {modelSearch && (
                    <button
                      type="button"
                      onClick={() => setModelSearch("")}
                      aria-label="Clear model filter"
                      className="absolute right-2 grid size-6 place-items-center rounded-md text-fg-3 hover:text-fg"
                    >
                      <X size={13} />
                    </button>
                  )}
                </label>
                <Button size="sm" variant="ghost" onClick={selectAllModels} disabled={saveModels.isPending}>
                  Select all
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() => setSelectedModels([])}
                  disabled={saveModels.isPending || selectedModels.length === 0}
                >
                  Clear
                </Button>
              </div>

              <div className="flex items-center justify-between text-xs text-fg-3">
                <span className="num">
                  {selectedModels.length} of {catalogItems.length} selected
                </span>
                {selectedModels.length === 0 && (
                  <span className="text-warn">No models selected — requests will be rejected.</span>
                )}
              </div>

              <div className="flex max-h-[280px] flex-col gap-1 overflow-y-auto rounded-2xl border border-line bg-panel-2 p-2">
                {extraSelected.map((id) => (
                  <label
                    key={id}
                    className="relative flex cursor-pointer items-center gap-2.5 rounded-xl px-2.5 py-2 text-left transition-colors hover:bg-raise"
                  >
                    <input
                      type="checkbox"
                      checked
                      onChange={() => toggleModel(id)}
                      className="peer absolute inset-0 cursor-pointer opacity-0"
                    />
                    <span
                      aria-hidden
                      className="pointer-events-none grid size-4 shrink-0 place-items-center rounded-[4px] border border-lime bg-lime text-ink peer-focus-visible:outline-2 peer-focus-visible:outline-lime"
                    >
                      <Check size={11} strokeWidth={3} />
                    </span>
                    <span className="pointer-events-none min-w-0 flex-1">
                      <span className="block truncate text-[13px] font-medium text-fg num">{id}</span>
                      <span className="block text-[11px] text-warn">Not in current catalog</span>
                    </span>
                  </label>
                ))}
                {filteredCatalog.length === 0 ? (
                  <p className="px-3 py-6 text-center text-xs text-fg-3">No models match “{modelSearch}”.</p>
                ) : (
                  filteredCatalog.map((m) => {
                    const checked = selectedModels.includes(m.upstream_id);
                    const primary = m.display || m.upstream_id;
                    return (
                      <label
                        key={m.upstream_id}
                        className="relative flex cursor-pointer items-center gap-2.5 rounded-xl px-2.5 py-2 text-left transition-colors hover:bg-raise"
                      >
                        <input
                          type="checkbox"
                          checked={checked}
                          onChange={() => toggleModel(m.upstream_id)}
                          className="peer absolute inset-0 cursor-pointer opacity-0"
                        />
                        <span
                          aria-hidden
                          className={`pointer-events-none grid size-4 shrink-0 place-items-center rounded-[4px] border transition-colors peer-focus-visible:outline-2 peer-focus-visible:outline-lime ${
                            checked ? "border-lime bg-lime text-ink" : "border-[#3f3f46] bg-transparent"
                          }`}
                        >
                          {checked && <Check size={11} strokeWidth={3} />}
                        </span>
                        <span className="pointer-events-none min-w-0 flex-1">
                          <span className="block truncate text-[13px] font-medium text-fg">{primary}</span>
                          {m.display && m.display !== m.upstream_id && (
                            <span className="block truncate text-[11px] text-fg-3 num">{m.upstream_id}</span>
                          )}
                        </span>
                        {m.gone && (
                          <span className="pointer-events-none shrink-0 rounded-md bg-bad/12 px-1.5 py-0.5 text-[10.5px] font-medium text-bad">
                            Gone
                          </span>
                        )}
                      </label>
                    );
                  })
                )}
              </div>
            </>
          )}

          {saveModels.isError && (
            <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
              {errorText(saveModels.error)}
            </p>
          )}
          {statusNotice && !saveModels.isError && (
            <p role="status" className="rounded-xl bg-ok/10 px-3 py-2 text-[13px] text-ok">
              {statusNotice}
            </p>
          )}
        </div>
      )}

      {a && !choosingModels && (
        <div className="flex flex-col gap-1">
          <p className="mb-3 text-[13px] text-fg-2">
            {kindLabel(a.provider)}
            {a.group ? ` · ${a.group}` : ""} · priority <span className="num">{a.priority}</span>
          </p>
          {action(
            probe.isPending ? "Refreshing quota…" : "Refresh quota",
            <RefreshCw size={15} className={probe.isPending ? "animate-spin" : ""} />,
            () => {
              setStatusNotice(null);
              probe.mutate();
            },
          )}
          {a.provider === "gemini" &&
            action(
              rotate.isPending ? "Rotating cookies…" : "Rotate cookies now",
              <Cookie size={15} className={rotate.isPending ? "animate-pulse" : ""} />,
              () => {
                setStatusNotice(null);
                rotate.mutate();
              },
            )}
          {onRelogin &&
            isLoginFlowKind(kind) &&
            action("Log in again", <LogIn size={15} />, () => {
              onClose();
              onRelogin(a);
            })}
          {kind === "commandcode" &&
            action(
              "Choose models",
              <Boxes size={15} />,
              openModels,
              "",
              <span className="text-xs text-fg-3 num">
                {initialModelCount > 0 ? `${initialModelCount} selected` : "None"}
              </span>,
            )}
          {action(
            quarantined ? "Unlock account" : paused ? "Resume" : "Pause",
            quarantined || paused ? <Play size={15} /> : <Pause size={15} />,
            () => patch.mutate({ status: quarantined || paused ? "active" : "paused" }),
          )}
          <div className="flex gap-1">
            {action("Priority up", <ArrowUp size={15} />, () => patch.mutate({ priority: a.priority + 1 }))}
            {action("Priority down", <ArrowDown size={15} />, () =>
              patch.mutate({ priority: Math.max(0, a.priority - 1) }),
            )}
          </div>
          {a.provider === "freepi" && (
            <>
              <div className="mt-1 flex items-center justify-between gap-3 rounded-xl px-3.5 py-2.5 hover:bg-panel-2">
                <div className="min-w-0">
                  <p className="text-[13px] font-medium text-fg">Report ads</p>
                  <p className="text-xs text-fg-3">Report background impressions for this account.</p>
                </div>
                <Toggle
                  checked={autoAdChecked}
                  disabled={pending}
                  label={`Report ads for ${accountTitle(a)}`}
                  onChange={(next) => {
                    setStatusNotice(null);
                    toggleAutoAd.mutate(next);
                  }}
                />
              </div>
              {action("Reset session", <RotateCcw size={15} />, () => {
                setStatusNotice(null);
                reset.mutate();
              })}
            </>
          )}
          <div className="my-1.5 rounded-xl border border-line bg-panel-2/60 px-3 py-2.5">
            <Field label="Route">
              {(ids) => (
                <Select
                  {...ids}
                  value={selectedRoute}
                  disabled={pending}
                  onChange={(e) => {
                    const next = e.target.value;
                    setSelectedRoute(next);
                    setStatusNotice(null);
                    saveRoute.mutate(next);
                  }}
                >
                  {routeOptions.map((opt) => (
                    <option key={opt.id || "__default__"} value={opt.id}>
                      {opt.label}
                    </option>
                  ))}
                </Select>
              )}
            </Field>
          </div>
          <div className="my-1 h-px bg-line" />
          {action(
            "Delete account",
            <Trash2 size={15} />,
            () => {
              onClose();
              onDelete(a);
            },
            "text-bad hover:text-bad",
          )}

          {activeError && (
            <p role="alert" className="mt-3 rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
              {errorText(activeError)}
            </p>
          )}
          {statusNotice && !activeError && (
            <p role="status" className="mt-3 rounded-xl bg-ok/10 px-3 py-2 text-[13px] text-ok">
              {statusNotice}
            </p>
          )}
        </div>
      )}
    </Dialog>
  );
}
