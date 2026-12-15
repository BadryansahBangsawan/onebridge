import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Activity,
  AlertCircle,
  CheckCircle2,
  Clock,
  Globe,
  Laptop,
  MoreHorizontal,
  Pencil,
  Plus,
  Server,
  Trash2,
} from "lucide-react";
import { type FormEvent, useEffect, useRef, useState } from "react";
import { formatMs, kindLabel } from "../../lib/entities";
import { formatAgo } from "../../lib/format";
import { providersQuery } from "../../lib/queries";
import { useOnce } from "../../lib/useOnce";
import { useProviderProfiles } from "../../lib/useProviderProfile";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { Dialog } from "../../ui/Dialog";
import { Field, Select, TextInput } from "../../ui/Fields";
import { Pill, type Tone } from "../../ui/Pill";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { Segmented } from "../../ui/Segmented";
import { Empty, errorText, Skeleton } from "../../ui/States";
import { Toggle } from "../../ui/Toggle";
import { useDiscardGuard } from "../../ui/useDiscardGuard";
import {
  type DeviceTunnel,
  type EgressRoute,
  egressAssignmentsQuery,
  egressRoutesQuery,
  egressTunnelsQuery,
  type RouteAssignment,
  type RouteKind,
  type RouteStatus,
  settingsApi,
  type TunnelMode,
  type TunnelState,
  type TunnelUpdateBody,
} from "./api";
import { routeFormErrors, transportText, tunnelErrors } from "./form";
import { LoadError, Section } from "./Section";

const ROUTE_DOT: Record<RouteStatus, string> = {
  ok: "bg-ok",
  down: "bg-bad",
  unknown: "bg-fg-3",
};

const ROUTE_STATUS_LABEL: Record<RouteStatus, string> = {
  ok: "Online",
  down: "Down",
  unknown: "Not checked",
};

const TUNNEL_TONE: Record<TunnelState, Tone> = {
  off: "neutral",
  connecting: "warn",
  connected: "ok",
  error: "bad",
};

const TUNNEL_LABEL: Record<TunnelState, string> = {
  off: "Off",
  connecting: "Connecting",
  connected: "Connected",
  error: "Error",
};

function RouteIcon({ kind }: { kind: RouteKind }) {
  const Icon = kind === "direct" ? Server : kind === "tunnel" ? Laptop : Globe;
  return (
    <span className="grid size-[34px] shrink-0 place-items-center rounded-[10px] bg-raise text-fg-2">
      <Icon size={16} aria-hidden />
    </span>
  );
}

function formatHint(hint: string): string {
  return hint.startsWith("•••") ? hint : `•••${hint}`;
}

function routeSubtitle(route: EgressRoute): string {
  const parts: string[] = [];
  if (route.kind === "direct") {
    parts.push("This host · always on");
  } else if (route.kind === "tunnel") {
    parts.push("Device tunnel");
    if (route.status === "ok" && route.checked_at) {
      parts.push(`checked ${formatAgo(route.checked_at)}`);
    }
  } else {
    parts.push(route.proxy_url_hint ? `Proxy URL · ${formatHint(route.proxy_url_hint)}` : "Proxy URL");
  }

  if (route.status === "down") {
    parts.push(
      route.error
        ? transportText(route.error)
        : route.checked_at
          ? `failed ${formatAgo(route.checked_at)}`
          : "failed",
    );
  }

  if (route.used_by.length > 0) {
    const names = route.used_by.map((u) => kindLabel(u.provider)).join(", ");
    parts.push(`used by ${names}`);
  } else if (route.kind === "proxy") {
    parts.push("not used yet");
  }

  return parts.join(" · ");
}

export function RoutesSection({
  adding: controlledAdding,
  onOpenAdd,
  onCloseAdd,
}: {
  adding?: boolean;
  onOpenAdd?: () => void;
  onCloseAdd?: () => void;
} = {}) {
  const routes = useQuery(egressRoutesQuery);
  const [localAdding, setLocalAdding] = useState(false);
  const [editing, setEditing] = useState<EgressRoute | null>(null);
  const [deleting, setDeleting] = useState<EgressRoute | null>(null);
  const qc = useQueryClient();

  const adding = controlledAdding ?? localAdding;
  const openAdd = onOpenAdd ?? (() => setLocalAdding(true));
  const closeAdd = onCloseAdd ?? (() => setLocalAdding(false));

  const remove = useMutation({
    mutationFn: (id: string) => settingsApi.routes.remove(id),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["egress", "routes"] });
      void qc.invalidateQueries({ queryKey: ["egress", "assignments"] });
    },
  });

  return (
    <Section
      id="routes"
      title="Routes"
      description="The IP a provider uses to reach the internet. Tested every minute."
      headerAction={
        !onOpenAdd ? (
          <Button variant="primary" size="sm" onClick={openAdd}>
            <Plus size={14} />
            Add route
          </Button>
        ) : undefined
      }
    >
      {routes.isPending && <Skeleton className="h-28" />}
      {routes.isError && (
        <LoadError error={routes.error} onRetry={() => routes.refetch()} retrying={routes.isFetching} />
      )}
      {routes.data && routes.data.length === 0 && (
        <Empty
          icon={<Globe size={20} />}
          title="No routes yet"
          action={
            <Button variant="primary" size="sm" onClick={openAdd}>
              Add route
            </Button>
          }
        >
          Add a proxy URL or enable a device tunnel to route providers through another IP.
        </Empty>
      )}
      {routes.data && routes.data.length > 0 && (
        <ul className="-mx-5 -mb-5 divide-y divide-line border-t border-line sm:-mx-[22px] sm:-mb-[22px]">
          {routes.data.map((route) => (
            <RouteRow
              key={route.id}
              route={route}
              onEdit={() => setEditing(route)}
              onDelete={() => setDeleting(route)}
            />
          ))}
        </ul>
      )}

      <RouteDialog
        key={adding ? "add" : editing ? `edit-${editing.id}` : "closed"}
        open={adding || editing !== null}
        route={editing}
        onClose={() => {
          closeAdd();
          setEditing(null);
        }}
        onSaved={() => {
          closeAdd();
          setEditing(null);
          void qc.invalidateQueries({ queryKey: ["egress", "routes"] });
          void qc.invalidateQueries({ queryKey: ["egress", "assignments"] });
        }}
      />

      <ConfirmDialog
        open={deleting !== null}
        onClose={() => setDeleting(null)}
        title="Delete route?"
        body={
          <>
            Remove <span className="font-semibold text-fg">{deleting?.name}</span>? Providers still assigned
            to it must be switched first.
          </>
        }
        confirmLabel="Delete route"
        onConfirm={() => remove.mutateAsync(deleting?.id ?? "")}
      />
    </Section>
  );
}

function RouteRow({
  route,
  onEdit,
  onDelete,
}: {
  route: EgressRoute;
  onEdit: () => void;
  onDelete: () => void;
}) {
  const qc = useQueryClient();
  const [menuOpen, setMenuOpen] = useState(false);
  const menuRef = useRef<HTMLDivElement>(null);

  const test = useMutation({
    mutationFn: () => settingsApi.routes.test(route.id),
    onSuccess: (updated) => {
      qc.setQueryData<EgressRoute[]>(["egress", "routes"], (prev) =>
        prev ? prev.map((r) => (r.id === updated.id ? updated : r)) : [updated],
      );
    },
  });

  useEffect(() => {
    if (!menuOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMenuOpen(false);
    };
    const onDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) setMenuOpen(false);
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("mousedown", onDown);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("mousedown", onDown);
    };
  }, [menuOpen]);

  return (
    <li className="px-5 py-3.5 sm:px-[22px]">
      <div className="flex flex-col gap-2.5 sm:flex-row sm:items-center sm:justify-between sm:gap-3">
        <div className="flex min-w-0 items-center gap-3 sm:flex-1">
          <RouteIcon kind={route.kind} />
          <div className="min-w-0 flex-1">
            <p className="truncate text-[13.5px] font-medium text-fg">{route.name}</p>
            <p
              className="mt-0.5 truncate text-xs text-fg-3"
              title={
                route.status === "down" && route.error
                  ? `${routeSubtitle(route)} · ${route.error}`
                  : routeSubtitle(route)
              }
            >
              {routeSubtitle(route)}
            </p>
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-3 pl-[46px] sm:justify-end sm:gap-4 sm:pl-0">
          <div className="flex items-center gap-3 sm:gap-4">
            <span
              className="inline-flex items-center gap-1.5 text-xs text-fg-2"
              title={ROUTE_STATUS_LABEL[route.status]}
            >
              <span aria-hidden className={`size-2 shrink-0 rounded-full ${ROUTE_DOT[route.status]}`} />
              <span className="sr-only">{ROUTE_STATUS_LABEL[route.status]}</span>
              <span className="font-mono text-[12.5px] num">{route.exit_ip_hint ?? "—"}</span>
            </span>

            <span className="min-w-[54px] text-right font-mono text-[12.5px] text-fg-2 num">
              {route.handshake_ms != null ? formatMs(route.handshake_ms) : "—"}
            </span>
          </div>

          <div className="flex items-center gap-2 sm:gap-3">
            <Button
              size="sm"
              variant="secondary"
              onClick={() => test.mutate()}
              disabled={test.isPending}
              busy={test.isPending}
            >
              <Activity size={14} className="text-fg-2" />
              {test.isPending ? "Testing…" : "Test"}
            </Button>

            {route.kind !== "direct" ? (
              <div ref={menuRef} className="relative">
                <button
                  type="button"
                  aria-label={`Actions for ${route.name}`}
                  aria-expanded={menuOpen}
                  aria-haspopup="menu"
                  onClick={() => setMenuOpen((o) => !o)}
                  className="grid size-8 place-items-center rounded-[10px] border border-transparent text-fg-3 transition-colors hover:border-line-2 hover:bg-panel-2 hover:text-fg"
                >
                  <MoreHorizontal size={16} />
                </button>
                {menuOpen && (
                  <div
                    role="menu"
                    aria-label={`${route.name} options`}
                    className="absolute right-0 z-20 mt-1.5 w-36 rounded-[12px] border border-line-2 bg-panel p-1 shadow-[0_16px_40px_rgba(0,0,0,0.55)]"
                  >
                    <button
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        setMenuOpen(false);
                        onEdit();
                      }}
                      className="flex w-full items-center gap-2 rounded-[8px] px-2.5 py-2 text-left text-xs font-medium text-fg-2 transition-colors hover:bg-panel-2 hover:text-fg"
                    >
                      <Pencil size={13} />
                      Edit
                    </button>
                    <button
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        setMenuOpen(false);
                        onDelete();
                      }}
                      className="flex w-full items-center gap-2 rounded-[8px] px-2.5 py-2 text-left text-xs font-medium text-bad transition-colors hover:bg-bad/10"
                    >
                      <Trash2 size={13} />
                      Delete
                    </button>
                  </div>
                )}
              </div>
            ) : (
              <span className="hidden w-8 sm:block" aria-hidden />
            )}
          </div>
        </div>
      </div>

      {test.isError && (
        <p role="alert" className="mt-2 rounded-lg bg-bad/10 px-2.5 py-1.5 text-xs text-bad">
          Test failed. {errorText(test.error)}
        </p>
      )}
    </li>
  );
}

function RouteDialog({
  open,
  route,
  onClose,
  onSaved,
}: {
  open: boolean;
  route: EgressRoute | null;
  onClose: () => void;
  onSaved: () => void;
}) {
  const isEdit = route !== null;
  const allowProxyEdit = !isEdit || route.kind === "proxy";
  const [name, setName] = useState(route?.name ?? "");
  const [proxyUrl, setProxyUrl] = useState("");
  const [attempted, setAttempted] = useState(false);
  const dirty = name.trim() !== (route?.name ?? "").trim() || proxyUrl.trim() !== "";
  const { guard, dialog: discardDialog } = useDiscardGuard(dirty);

  const errors = routeFormErrors({
    name,
    proxy_url: allowProxyEdit ? proxyUrl : "",
    requireUrl: !isEdit,
  });
  const invalid = Object.keys(errors).length > 0;

  const save = useMutation({
    mutationFn: () => {
      if (isEdit && route) {
        const body: { name?: string; proxy_url?: string } = { name: name.trim() };
        if (allowProxyEdit && proxyUrl.trim()) body.proxy_url = proxyUrl.trim();
        return settingsApi.routes.update(route.id, body);
      }
      return settingsApi.routes.create({ name: name.trim(), proxy_url: proxyUrl.trim() });
    },
    onSuccess: onSaved,
  });
  const send = useOnce(() => save.mutateAsync());

  function submit(e: FormEvent) {
    e.preventDefault();
    setAttempted(true);
    if (invalid) return;
    void send();
  }

  return (
    <>
      <Dialog
        open={open}
        onClose={() => guard(onClose)}
        title={isEdit ? `Edit ${route?.name}` : "Add route"}
        subtitle={
          isEdit ? "Update route name or proxy URL." : "Route providers through an HTTP or SOCKS5 proxy."
        }
        width={480}
        footer={
          <>
            <Button variant="ghost" onClick={() => guard(onClose)} disabled={save.isPending}>
              Cancel
            </Button>
            <Button
              variant="primary"
              type="submit"
              form="egress-route-form"
              disabled={save.isPending}
              busy={save.isPending}
            >
              {save.isPending ? "Saving…" : isEdit ? "Save" : "Add route"}
            </Button>
          </>
        }
      >
        <form id="egress-route-form" onSubmit={submit} noValidate className="flex flex-col gap-4">
          <Field label="Name" error={attempted ? errors.name : undefined}>
            {({ id, described, invalid: bad }) => (
              <TextInput
                id={id}
                described={described}
                invalid={bad}
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder="Residential SG"
                autoComplete="off"
              />
            )}
          </Field>

          {allowProxyEdit && (
            <Field
              label="Proxy URL"
              error={attempted ? errors.proxy_url : undefined}
              hint={
                isEdit && route?.proxy_url_hint
                  ? `Stored (${formatHint(route.proxy_url_hint)}). Leave blank to keep it unchanged.`
                  : "Use http://, https://, socks5:// or socks5h://."
              }
            >
              {({ id, described, invalid: bad }) => (
                <TextInput
                  id={id}
                  described={described}
                  invalid={bad}
                  value={proxyUrl}
                  onChange={(e) => setProxyUrl(e.target.value)}
                  placeholder={isEdit ? "New proxy URL (blank keeps)" : "socks5h://127.0.0.1:1080"}
                  spellCheck={false}
                  autoComplete="off"
                  inputMode="url"
                />
              )}
            </Field>
          )}

          {save.isError && (
            <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
              {errorText(save.error)}
            </p>
          )}
        </form>
      </Dialog>
      {discardDialog}
    </>
  );
}

export function AssignmentsSection() {
  const qc = useQueryClient();
  const assignments = useQuery(egressAssignmentsQuery);
  const routes = useQuery(egressRoutesQuery);
  const providers = useQuery(providersQuery);
  const [savingProvider, setSavingProvider] = useState<string | null>(null);
  const [savedProvider, setSavedProvider] = useState<string | null>(null);
  const [failed, setFailed] = useState<{ provider: string; route: string; error: unknown } | null>(null);
  const profileFor = useProviderProfiles();

  const assign = useMutation({
    mutationFn: ({ provider, route }: { provider: string; route: string }) =>
      settingsApi.assignments.set(provider, route),
    onMutate: ({ provider }) => {
      setSavingProvider(provider);
      setSavedProvider(null);
      setFailed(null);
    },
    onSuccess: (updated) => {
      setSavedProvider(updated.provider);
      qc.setQueryData<RouteAssignment[]>(["egress", "assignments"], (prev) =>
        prev ? prev.map((row) => (row.provider === updated.provider ? updated : row)) : [updated],
      );
      void qc.invalidateQueries({ queryKey: ["egress", "routes"] });
    },
    onError: (err, vars) => {
      setFailed({ provider: vars.provider, route: vars.route, error: err });
    },
    onSettled: () => setSavingProvider(null),
  });

  const routeList = routes.data ?? [];
  const providerMeta = new Map((providers.data ?? []).map((p) => [p.id, p]));
  const routeName = (id: string) => routeList.find((r) => r.id === id)?.name ?? id;

  return (
    <Section
      id="route-assignments"
      title="Which route each provider uses"
      description="Applies right away, no restart."
    >
      {assignments.isPending && <Skeleton className="h-32" />}
      {assignments.isError && (
        <LoadError
          error={assignments.error}
          onRetry={() => assignments.refetch()}
          retrying={assignments.isFetching}
        />
      )}
      {assignments.data && assignments.data.length === 0 && (
        <p className="text-[13px] text-fg-3">No providers configured yet.</p>
      )}
      {assignments.data && assignments.data.length > 0 && (
        <ul className="-mx-5 -mb-5 divide-y divide-line border-t border-line sm:-mx-[22px] sm:-mb-[22px]">
          {assignments.data.map((row) => {
            const p = providerMeta.get(row.provider);
            const kind = p?.kind ?? row.provider;
            const displayName = p?.display || kindLabel(kind);
            const fromEnv = row.source === "env";
            const envName = `ONEBRIDGE_EGRESS_${row.provider.toUpperCase().replace(/[^A-Z0-9]/g, "_")}`;
            const hasOption = routeList.some((r) => r.id === row.route);
            const rowFailed = failed?.provider === row.provider ? failed : null;

            return (
              <li key={row.provider} className="px-5 py-3.5 sm:px-[22px]">
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <div className="flex min-w-0 flex-1 items-center gap-3">
                    <ProviderLogo
                      kind={kind}
                      name={displayName}
                      profile={profileFor(row.provider)}
                      size={30}
                    />
                    <div className="min-w-0 flex-1">
                      <p className="truncate text-[13.5px] font-medium text-fg">{displayName}</p>
                      {fromEnv ? (
                        <p className="mt-0.5 truncate font-mono text-xs text-fg-3">Set by {envName}</p>
                      ) : row.overrides.length > 0 ? (
                        <p className="mt-0.5 truncate text-xs text-fg-3">
                          {row.overrides.length === 1
                            ? `1 account on ${routeName(row.overrides[0]?.route ?? "")}`
                            : `${row.overrides.length} accounts overridden`}
                        </p>
                      ) : null}
                    </div>
                  </div>

                  <div className="flex w-full items-center gap-2 sm:w-[220px]">
                    <Select
                      aria-label={`Route for ${displayName}`}
                      value={row.route}
                      disabled={fromEnv || savingProvider === row.provider}
                      onChange={(e) => assign.mutate({ provider: row.provider, route: e.target.value })}
                      className="h-9 bg-well text-[13px] disabled:opacity-60"
                    >
                      {!hasOption && <option value={row.route}>{row.route}</option>}
                      {routeList.map((r) => (
                        <option key={r.id} value={r.id}>
                          {r.name}
                        </option>
                      ))}
                    </Select>
                  </div>
                </div>

                {savedProvider === row.provider && !rowFailed && (
                  <p role="status" className="mt-1.5 text-right text-xs text-ok">
                    Saved
                  </p>
                )}
                {rowFailed && (
                  <div role="alert" className="mt-2 flex items-center justify-between gap-2 text-xs text-bad">
                    <span>{errorText(rowFailed.error)}</span>
                    <Button
                      size="sm"
                      onClick={() => assign.mutate({ provider: rowFailed.provider, route: rowFailed.route })}
                    >
                      Retry
                    </Button>
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </Section>
  );
}

export function TunnelSection() {
  const tunnels = useQuery(egressTunnelsQuery);
  const routes = useQuery(egressRoutesQuery);
  const [adding, setAdding] = useState(false);
  const [managing, setManaging] = useState<DeviceTunnel | null>(null);
  const qc = useQueryClient();

  const routeById = new Map((routes.data ?? []).map((r) => [r.id, r]));
  const hasTunnels = Boolean(tunnels.data && tunnels.data.length > 0);

  return (
    <Section
      id="tunnel"
      title="Device tunnel"
      description="Share this host's IP over SSH or use a peer's IP as a route."
      headerAction={
        hasTunnels ? (
          <Button size="sm" variant="secondary" onClick={() => setAdding(true)}>
            <Plus size={14} />
            Add tunnel
          </Button>
        ) : undefined
      }
    >
      {tunnels.isPending && <Skeleton className="h-20" />}
      {tunnels.isError && (
        <LoadError error={tunnels.error} onRetry={() => tunnels.refetch()} retrying={tunnels.isFetching} />
      )}
      {tunnels.data && tunnels.data.length === 0 && (
        <div className="flex flex-wrap items-center justify-between gap-3">
          <p className="text-[13px] text-fg-3">No device tunnels configured on this host.</p>
          <Button size="sm" variant="primary" onClick={() => setAdding(true)}>
            <Plus size={14} />
            Add tunnel
          </Button>
        </div>
      )}
      {tunnels.data && tunnels.data.length > 0 && (
        <ul className="-mx-5 -mb-5 divide-y divide-line border-t border-line sm:-mx-[22px] sm:-mb-[22px]">
          {tunnels.data.map((tunnel) => {
            const title = tunnel.mode === "share" ? "Share this host's IP" : "Use peer's IP";
            const portLabel =
              tunnel.mode === "share"
                ? tunnel.remote_port != null
                  ? `port ${tunnel.remote_port}`
                  : null
                : tunnel.local_port != null
                  ? `SOCKS :${tunnel.local_port}`
                  : null;
            const sub = [
              tunnel.ssh_host || "No SSH host",
              portLabel,
              tunnel.state === "connected" && tunnel.rtt_ms != null ? `${tunnel.rtt_ms} ms` : null,
            ]
              .filter(Boolean)
              .join(" · ");

            return (
              <li key={tunnel.id} className="px-5 py-3.5 sm:px-[22px]">
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <div className="flex min-w-0 flex-1 items-center gap-3">
                    <span className="grid size-[34px] shrink-0 place-items-center rounded-[10px] bg-raise text-fg-2">
                      <Laptop size={16} aria-hidden />
                    </span>
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-[13.5px] font-medium text-fg">{title}</span>
                        <Pill tone={TUNNEL_TONE[tunnel.state]}>{TUNNEL_LABEL[tunnel.state]}</Pill>
                      </div>
                      <p className="mt-0.5 truncate text-xs text-fg-3 num">{sub}</p>
                    </div>
                  </div>
                  <Button size="sm" variant="secondary" onClick={() => setManaging(tunnel)}>
                    Manage
                  </Button>
                </div>
                {tunnel.error && tunnel.state === "error" && (
                  <p className="mt-2 text-xs text-bad">{tunnel.error}</p>
                )}
              </li>
            );
          })}
        </ul>
      )}

      {adding && (
        <AddTunnelDialog
          open={adding}
          onClose={() => setAdding(false)}
          onSaved={() => {
            setAdding(false);
            void qc.invalidateQueries({ queryKey: ["egress", "tunnels"] });
            void qc.invalidateQueries({ queryKey: ["egress", "routes"] });
          }}
        />
      )}

      {managing && (
        <ManageTunnelDialog
          key={managing.id}
          open={managing !== null}
          tunnel={managing}
          linkedRoute={managing.route_id ? routeById.get(managing.route_id) : undefined}
          onClose={() => setManaging(null)}
          onSaved={() => {
            setManaging(null);
            void qc.invalidateQueries({ queryKey: ["egress", "tunnels"] });
            void qc.invalidateQueries({ queryKey: ["egress", "routes"] });
          }}
        />
      )}
    </Section>
  );
}

function AddTunnelDialog({
  open,
  onClose,
  onSaved,
}: {
  open: boolean;
  onClose: () => void;
  onSaved: () => void;
}) {
  const [mode, setMode] = useState<TunnelMode>("share");
  const [sshHost, setSshHost] = useState("");
  const [port, setPort] = useState("");
  const [enabled, setEnabled] = useState(false);
  const [attempted, setAttempted] = useState(false);
  const dirty = mode !== "share" || sshHost.trim() !== "" || port.trim() !== "" || enabled;
  const { guard, dialog: discardDialog } = useDiscardGuard(dirty);

  const baseErrors = tunnelErrors({
    enabled: true,
    ssh_host: sshHost,
    remote_port: mode === "share" ? port : "",
    local_port: mode === "use" ? port : "",
  });
  const portTrimmed = port.trim();
  const portError = !portTrimmed
    ? mode === "share"
      ? "Enter the remote port."
      : "Enter the local SOCKS port."
    : mode === "share"
      ? baseErrors.remote_port
      : baseErrors.local_port;
  const hostError = baseErrors.ssh_host;
  const invalid = Boolean(hostError || portError);

  const save = useMutation({
    mutationFn: ({ id, body }: { id: string; body: TunnelUpdateBody }) =>
      settingsApi.tunnels.update(id, body),
    onSuccess: onSaved,
  });
  const send = useOnce((payload: { id: string; body: TunnelUpdateBody }) => save.mutateAsync(payload));

  function submit(e: FormEvent) {
    e.preventDefault();
    setAttempted(true);
    if (invalid) return;
    const portNum = Number(portTrimmed);
    const id = `${mode}-${portNum}`;
    const body: TunnelUpdateBody =
      mode === "share"
        ? { enabled, ssh_host: sshHost.trim(), remote_port: portNum }
        : { enabled, ssh_host: sshHost.trim(), local_port: portNum };
    void send({ id, body });
  }

  return (
    <>
      <Dialog
        open={open}
        onClose={() => guard(onClose)}
        title="Add tunnel"
        width={460}
        footer={
          <>
            <Button variant="ghost" onClick={() => guard(onClose)} disabled={save.isPending}>
              Cancel
            </Button>
            <Button
              variant="primary"
              type="submit"
              form="add-tunnel-form"
              disabled={save.isPending}
              busy={save.isPending}
            >
              {save.isPending ? "Saving…" : "Save"}
            </Button>
          </>
        }
      >
        <form id="add-tunnel-form" onSubmit={submit} noValidate className="flex flex-col gap-4">
          <div className="flex flex-col gap-1.5">
            <span className="text-[13px] font-medium text-fg-2">Mode</span>
            <Segmented
              ariaLabel="Tunnel mode"
              surface="inset"
              fullWidth
              value={mode}
              onChange={(next) => {
                setMode(next);
                save.reset();
              }}
              options={[
                { value: "share", label: "Share this host's IP" },
                { value: "use", label: "Use a peer's IP" },
              ]}
            />
            <p className="text-xs text-fg-3">
              {mode === "share"
                ? "Runs ssh -R to lend this host's IP to the peer."
                : "Runs ssh -D to route providers through the peer's IP."}
            </p>
          </div>

          <Field
            label="SSH host"
            error={attempted ? hostError : undefined}
            hint="Uses the SSH host alias from ~/.ssh/config (for example bbserver). Your SSH key never leaves this machine."
          >
            {({ id, described, invalid: bad }) => (
              <TextInput
                id={id}
                described={described}
                invalid={bad}
                value={sshHost}
                onChange={(e) => {
                  setSshHost(e.target.value);
                  if (save.isError) save.reset();
                }}
                placeholder="bbserver"
                autoComplete="off"
                spellCheck={false}
              />
            )}
          </Field>

          <Field
            label={mode === "share" ? "Remote port" : "Local SOCKS port"}
            error={attempted ? portError : undefined}
            hint={
              mode === "share"
                ? "Only reachable on the SSH host itself (127.0.0.1)."
                : "Localhost port used by OneBridge when routing through this tunnel."
            }
          >
            {({ id, described, invalid: bad }) => (
              <TextInput
                id={id}
                described={described}
                invalid={bad}
                type="number"
                min={1}
                max={65535}
                value={port}
                onChange={(e) => {
                  setPort(e.target.value);
                  if (save.isError) save.reset();
                }}
                placeholder="20183"
                className="font-mono num"
              />
            )}
          </Field>

          {mode === "share" && (
            <p className="rounded-xl border border-warn/25 bg-warn/10 px-3 py-2 text-xs text-warn">
              If another tunnel already holds that port on the SSH host, this one takes it over.
            </p>
          )}

          <div
            className={`flex items-center justify-between gap-4 rounded-[14px] border p-3.5 transition-colors ${
              enabled ? "border-lime/25 bg-olive-tint" : "border-line-2 bg-panel-2"
            }`}
          >
            <div className="min-w-0">
              <p className="text-[13.5px] font-semibold text-fg">Start now</p>
              <p className="mt-0.5 text-xs text-fg-2">
                {enabled
                  ? "Connect as soon as the tunnel is saved."
                  : "Save turned off so you can start it later."}
              </p>
            </div>
            <Toggle checked={enabled} onChange={setEnabled} label="Start now" />
          </div>

          {save.isError && (
            <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
              {errorText(save.error)}
            </p>
          )}
        </form>
      </Dialog>
      {discardDialog}
    </>
  );
}

function ManageTunnelDialog({
  open,
  tunnel,
  linkedRoute,
  onClose,
  onSaved,
}: {
  open: boolean;
  tunnel: DeviceTunnel;
  linkedRoute?: EgressRoute;
  onClose: () => void;
  onSaved: () => void;
}) {
  const [enabled, setEnabled] = useState(tunnel.enabled);
  const [sshHost, setSshHost] = useState(tunnel.ssh_host);
  const [remotePort, setRemotePort] = useState(tunnel.remote_port != null ? String(tunnel.remote_port) : "");
  const [localPort, setLocalPort] = useState(tunnel.local_port != null ? String(tunnel.local_port) : "");
  const [attempted, setAttempted] = useState(false);
  const dirty =
    enabled !== tunnel.enabled ||
    sshHost.trim() !== tunnel.ssh_host.trim() ||
    remotePort.trim() !== (tunnel.remote_port?.toString() ?? "") ||
    localPort.trim() !== (tunnel.local_port?.toString() ?? "");
  const { guard, dialog: discardDialog } = useDiscardGuard(dirty);

  const errors = tunnelErrors({
    enabled,
    ssh_host: sshHost,
    remote_port: remotePort,
    local_port: localPort,
  });
  const invalid = Object.keys(errors).length > 0;

  const save = useMutation({
    mutationFn: (body: TunnelUpdateBody) => settingsApi.tunnels.update(tunnel.id, body),
    onSuccess: onSaved,
  });
  const send = useOnce((body: TunnelUpdateBody) => save.mutateAsync(body));

  function submit(e: FormEvent) {
    e.preventDefault();
    setAttempted(true);
    if (invalid) return;
    const body: TunnelUpdateBody = {
      enabled,
      ssh_host: sshHost.trim(),
    };
    if (remotePort.trim()) body.remote_port = Number(remotePort.trim());
    if (localPort.trim()) body.local_port = Number(localPort.trim());
    void send(body);
  }

  const title = tunnel.mode === "share" ? "Share this host's IP" : "Use peer's IP";
  const peerDesc =
    tunnel.mode === "share"
      ? `${sshHost || "The peer"} can use this host's home IP.`
      : `Route providers through ${sshHost || "the peer"}'s IP.`;

  const step1 =
    tunnel.state === "connected"
      ? {
          tone: "ok" as const,
          text: `SSH connected${tunnel.rtt_ms != null ? ` · ${tunnel.rtt_ms} ms round trip` : ""}`,
        }
      : tunnel.state === "connecting"
        ? { tone: "warn" as const, text: `Connecting to ${tunnel.ssh_host || "peer"}…` }
        : tunnel.state === "error"
          ? { tone: "bad" as const, text: tunnel.error || "SSH connection failed" }
          : { tone: "neutral" as const, text: "Tunnel is off" };

  const activePort = tunnel.mode === "share" ? tunnel.remote_port : tunnel.local_port;
  const step2 =
    tunnel.state === "connected" && activePort != null
      ? {
          tone: "ok" as const,
          text:
            tunnel.mode === "share"
              ? `Port ${activePort} open on ${tunnel.ssh_host}`
              : `Local SOCKS port ${activePort} listening`,
        }
      : {
          tone: "neutral" as const,
          text: tunnel.mode === "share" ? "Waiting for remote port forward" : "Waiting for local SOCKS port",
        };

  const step3 = linkedRoute
    ? linkedRoute.status === "ok"
      ? {
          tone: "ok" as const,
          text: linkedRoute.exit_ip_hint
            ? `Exit IP seen: ${linkedRoute.exit_ip_hint}`
            : `Route ${linkedRoute.name} ready`,
        }
      : linkedRoute.status === "down"
        ? { tone: "bad" as const, text: linkedRoute.error || "Exit check failed" }
        : { tone: "neutral" as const, text: "Exit IP not checked yet" }
    : null;

  return (
    <>
      <Dialog
        open={open}
        onClose={() => guard(onClose)}
        title={title}
        width={460}
        footer={
          <>
            <Button variant="ghost" onClick={() => guard(onClose)} disabled={save.isPending}>
              Cancel
            </Button>
            <Button
              variant="primary"
              type="submit"
              form="manage-tunnel-form"
              disabled={save.isPending}
              busy={save.isPending}
            >
              {save.isPending ? "Saving…" : "Save"}
            </Button>
          </>
        }
      >
        <form id="manage-tunnel-form" onSubmit={submit} noValidate className="flex flex-col gap-4">
          <div
            className={`flex items-center justify-between gap-4 rounded-[14px] border p-3.5 transition-colors ${
              enabled ? "border-lime/25 bg-olive-tint" : "border-line-2 bg-panel-2"
            }`}
          >
            <div className="min-w-0">
              <p className="text-[13.5px] font-semibold text-fg">{enabled ? "Tunnel on" : "Tunnel off"}</p>
              <p className="mt-0.5 text-xs text-fg-2">{peerDesc}</p>
            </div>
            <Toggle checked={enabled} onChange={setEnabled} label="Tunnel on" />
          </div>

          <Field
            label="Peer"
            error={attempted ? errors.ssh_host : undefined}
            hint="Uses the SSH host from ~/.ssh/config. Your SSH key never leaves this machine."
          >
            {({ id, described, invalid: bad }) => (
              <TextInput
                id={id}
                described={described}
                invalid={bad}
                value={sshHost}
                onChange={(e) => setSshHost(e.target.value)}
                placeholder="bbserver"
                autoComplete="off"
                spellCheck={false}
              />
            )}
          </Field>

          {(tunnel.mode === "share" || tunnel.remote_port !== null) && (
            <Field
              label={tunnel.mode === "share" ? `Port on ${sshHost || "peer"}` : "Remote port"}
              error={attempted ? errors.remote_port : undefined}
              hint="Only reachable on the peer itself (127.0.0.1)."
            >
              {({ id, described, invalid: bad }) => (
                <TextInput
                  id={id}
                  described={described}
                  invalid={bad}
                  type="number"
                  min={1}
                  max={65535}
                  value={remotePort}
                  onChange={(e) => setRemotePort(e.target.value)}
                  placeholder="20181"
                  className="font-mono num"
                />
              )}
            </Field>
          )}

          {(tunnel.mode === "use" || tunnel.local_port !== null) && (
            <Field
              label="Local SOCKS port"
              error={attempted ? errors.local_port : undefined}
              hint="Localhost port used by OneBridge when routing through this tunnel."
            >
              {({ id, described, invalid: bad }) => (
                <TextInput
                  id={id}
                  described={described}
                  invalid={bad}
                  type="number"
                  min={1}
                  max={65535}
                  value={localPort}
                  onChange={(e) => setLocalPort(e.target.value)}
                  placeholder="20182"
                  className="font-mono num"
                />
              )}
            </Field>
          )}

          <div className="flex flex-col gap-2 rounded-[14px] border border-line bg-well p-3.5">
            <TunnelStep tone={step1.tone} text={step1.text} />
            <TunnelStep tone={step2.tone} text={step2.text} />
            {step3 && <TunnelStep tone={step3.tone} text={step3.text} />}
          </div>

          {save.isError && (
            <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
              {errorText(save.error)}
            </p>
          )}
        </form>
      </Dialog>
      {discardDialog}
    </>
  );
}

function TunnelStep({ tone, text }: { tone: "ok" | "warn" | "bad" | "neutral"; text: string }) {
  const Icon = tone === "ok" ? CheckCircle2 : tone === "bad" ? AlertCircle : Clock;
  const color =
    tone === "ok" ? "text-ok" : tone === "warn" ? "text-warn" : tone === "bad" ? "text-bad" : "text-fg-3";

  return (
    <div className="flex items-center gap-2 text-[12.5px]">
      <Icon size={15} className={`shrink-0 ${color}`} aria-hidden />
      <span className={tone === "neutral" ? "text-fg-3" : "text-fg"}>{text}</span>
    </div>
  );
}

/** Combined Network egress sections for standalone tests. */
export function EgressRoutesSection() {
  return (
    <div className="flex flex-col gap-4">
      <RoutesSection />
      <AssignmentsSection />
      <TunnelSection />
    </div>
  );
}
