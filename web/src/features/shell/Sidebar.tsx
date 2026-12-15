import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { Check, Copy, LogOut, PanelLeftClose, PanelLeftOpen, Plus, X } from "lucide-react";
import { useEffect, useId, useState } from "react";
import { api, type Health } from "../../lib/api";
import { formatMs, HEALTH_LABEL, providerTitle } from "../../lib/entities";
import { compact } from "../../lib/observe";
import {
  accountsQuery,
  combosQuery,
  keysQuery,
  modelsQuery,
  overviewQuery,
  peersQuery,
  providersQuery,
  systemQuery,
  updateQuery,
} from "../../lib/queries";
import { type StreamStatus, subscribeRequests } from "../../lib/stream";
import { Sparkline } from "../../ui/Chart";
import { Mark } from "../../ui/Mark";
import { motion, spring, useReducedMotion } from "../../ui/motion";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { requestsPerMinute, sparkValues } from "../overview/derive";
import { formatUptime } from "../settings/form";
import { useCopy } from "./clipboard";
import { NAV } from "./nav";
import { useShell } from "./ShellContext";

const STREAM_LABEL: Record<StreamStatus, string> = {
  connecting: "Connecting",
  live: "Live",
  reconnecting: "Reconnecting",
  down: "Offline",
};

const STREAM_DOT: Record<StreamStatus, string> = {
  connecting: "bg-ok",
  live: "bg-ok",
  reconnecting: "bg-warn",
  down: "bg-bad",
};

const HEALTH_DOT: Record<Health, string> = {
  healthy: "bg-ok",
  limited: "bg-warn",
  down: "bg-bad",
  idle: "bg-fg-4",
};

function endpointChip(apiBase: string): string {
  try {
    const u = new URL(apiBase);
    if ((u.hostname === "127.0.0.1" || u.hostname === "localhost" || u.hostname === "0.0.0.0") && u.port) {
      return `:${u.port}${u.pathname}`;
    }
    return `${u.host}${u.pathname}`;
  } catch {
    return apiBase.replace(/^https?:\/\//, "");
  }
}

function compactUptime(seconds: number): string {
  const days = Math.floor(seconds / 86_400);
  if (days >= 1) {
    const hours = Math.floor((seconds % 86_400) / 3600);
    return hours > 0 ? `up ${days}d ${hours}h` : `up ${days}d`;
  }
  return `up ${formatUptime(seconds)}`;
}

export function StreamDot({ status }: { status: StreamStatus }) {
  return (
    <span aria-hidden className="relative grid size-2.5 place-items-center">
      {status === "live" && (
        <span className="absolute inset-0 animate-ping rounded-full bg-ok/40 [animation-duration:2.4s]" />
      )}
      <span className={`size-1.5 rounded-full ${STREAM_DOT[status]}`} />
    </span>
  );
}

export function streamLabel(s: StreamStatus) {
  return STREAM_LABEL[s];
}

function useLiveRpm() {
  const { host } = useShell();
  const overview = useQuery(overviewQuery);
  const [live, setLive] = useState(0);
  const peerKey = host?.peerId ?? "";

  useEffect(() => subscribeRequests(() => setLive((n) => n + 1)), []);
  // biome-ignore lint/correctness/useExhaustiveDependencies: resetting on a new snapshot or host switch is the point
  useEffect(() => setLive(0), [overview.dataUpdatedAt, peerKey]);

  return {
    overview,
    rpm: requestsPerMinute(overview.data) + live,
  };
}

function Pulse({ rpm }: { rpm: number }) {
  const { caps, stream } = useShell();
  const { state, copy } = useCopy();
  const overview = useQuery(overviewQuery);
  const ttft = overview.data?.today.ttft_p50_ms;
  const spark = sparkValues(overview.data);
  const streamVisible = stream === "reconnecting" || stream === "down";
  const streamTone = stream === "down" ? "bg-bad/12 text-bad" : "bg-warn/12 text-warn";

  return (
    <div className="flex flex-col gap-2.5 rounded-[18px] border border-line bg-panel p-3.5 shadow-[inset_0_1px_0_rgb(255_255_255/0.03)]">
      <div className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-baseline gap-1.5">
          <span className="self-center">
            <StreamDot status={stream} />
          </span>
          <span className="text-[18px] leading-none font-semibold tracking-[-0.02em] num">
            {overview.isPending ? "—" : compact(rpm)}
          </span>
          <span className="text-[11px] text-fg-3">req/min</span>
        </div>
        <span className="shrink-0 text-[11.5px] text-fg-3 num">
          {ttft == null ? "—" : `p50 ${formatMs(ttft)}`}
        </span>
      </div>
      <p
        role="status"
        className={
          streamVisible
            ? `inline-flex w-fit items-center self-start rounded-md px-1.5 py-0.5 text-[11px] font-semibold ${streamTone}`
            : "sr-only"
        }
      >
        {streamLabel(stream)}
      </p>
      <div className="h-[28px]" aria-hidden>
        {spark.length > 1 ? (
          <Sparkline values={spark} width={180} height={28} className="w-full" />
        ) : (
          <div className="flex h-full items-center">
            <div className="h-px w-full bg-line-2" />
          </div>
        )}
      </div>
      <button
        type="button"
        onClick={() => copy(caps.api_base)}
        className="group flex h-11 items-center gap-2 rounded-[10px] bg-panel-2 px-2.5 text-left transition-colors hover:bg-raise lg:h-[30px]"
        aria-label={`Copy endpoint ${caps.api_base}`}
      >
        <span className="min-w-0 flex-1 truncate text-xs text-fg-2 num">{endpointChip(caps.api_base)}</span>
        {state === "copied" ? (
          <Check size={13} className="text-ok" />
        ) : (
          <Copy size={13} className="text-fg-3 group-hover:text-fg-2" />
        )}
        <span className="sr-only" aria-live="polite">
          {state === "copied" ? "Copied" : state === "failed" ? "Copy failed" : ""}
        </span>
      </button>
    </div>
  );
}

function Nav({
  collapsed,
  rpm,
  pathname,
  onNavigate,
}: {
  collapsed: boolean;
  rpm: number;
  pathname?: string;
  onNavigate?: () => void;
}) {
  const { stream } = useShell();
  const navId = useId();
  const reduce = useReducedMotion() || import.meta.env.MODE === "test";
  const providers = useQuery(providersQuery);
  const accounts = useQuery(accountsQuery);
  const combos = useQuery(combosQuery);
  const models = useQuery(modelsQuery);
  const keys = useQuery(keysQuery);
  const overview = useQuery(overviewQuery);
  const update = useQuery(updateQuery);
  const hasUpdate = update.data?.has_update === true;

  const healthyCount = providers.data?.filter((p) => p.health === "healthy").length ?? 0;
  const totalProviders = providers.data?.length ?? 0;
  const issuesCount = accounts.data
    ? accounts.data.filter(
        (a) =>
          a.status === "expired" ||
          a.status === "exhausted" ||
          a.status === "quarantined" ||
          a.status === "degraded",
      ).length
    : (overview.data?.attention.length ?? 0);

  function isItemActive(to: string): boolean {
    if (!pathname) return false;
    return to === "/" ? pathname === "/" : pathname === to || pathname.startsWith(`${to}/`);
  }

  function renderBadge(to: string, active: boolean) {
    if (to === "/logs") {
      return (
        <span className="inline-flex items-center gap-1.5 text-[11px] text-fg-3 num">
          <span className={`size-1.5 rounded-full ${STREAM_DOT[stream]}`} />
          {overview.isPending ? "0/m" : `${compact(rpm)}/m`}
        </span>
      );
    }
    if (to === "/providers" && providers.data) {
      return (
        <span className="text-[11px] text-fg-3 num">
          {healthyCount}/{totalProviders}
        </span>
      );
    }
    if (to === "/accounts" && issuesCount > 0) {
      return (
        <span className="grid h-[18px] min-w-[20px] place-items-center rounded-[9px] bg-bad/14 px-1.5 text-[11px] leading-none font-bold text-bad num">
          {issuesCount}
        </span>
      );
    }
    if (to === "/routing" && combos.data) {
      return (
        <span className={`text-[11px] font-medium num ${active ? "text-lime" : "text-fg-3"}`}>
          {combos.data.length}
        </span>
      );
    }
    if (to === "/models" && models.data) {
      return <span className="text-[11px] text-fg-3 num">{compact(models.data.length)}</span>;
    }
    if (to === "/keys" && keys.data) {
      const activeKeys = keys.data.filter((k) => k.revoked_at_ms === null).length;
      return <span className="text-[11px] text-fg-3 num">{activeKeys}</span>;
    }
    if (to === "/settings" && hasUpdate) {
      return (
        <span
          role="img"
          aria-label="Update available"
          title="Update available"
          className="inline-block size-2 rounded-full bg-lime shadow-[0_0_8px_rgb(212_255_58/0.75)]"
        />
      );
    }
    return null;
  }

  return (
    <nav aria-label="Main" className="flex flex-col gap-3.5">
      {NAV.map(({ section, items }) => (
        <div key={section} className="flex flex-col gap-1">
          {collapsed ? (
            <div className="mx-auto my-1 h-px w-6 bg-line-2" aria-hidden />
          ) : (
            <p className="px-2.5 text-[11px] font-semibold tracking-[0.08em] text-fg-3 uppercase">
              {section}
            </p>
          )}
          <ul className="flex flex-col gap-0.5">
            {items.map((item, i) => {
              const Icon = item.icon;
              const active = isItemActive(item.to);
              return (
                <li key={item.to}>
                  <Link
                    to={item.to}
                    onClick={onNavigate}
                    activeOptions={{ exact: item.to === "/" }}
                    title={
                      collapsed
                        ? item.to === "/settings" && hasUpdate
                          ? `${item.label} · Update available`
                          : item.label
                        : undefined
                    }
                    aria-label={
                      collapsed
                        ? item.to === "/settings" && hasUpdate
                          ? `${item.label} · Update available`
                          : item.label
                        : undefined
                    }
                    className={`group relative flex h-11 items-center gap-2.5 rounded-[11px] text-[13px] text-fg-2 transition-colors duration-150 hover:bg-panel-2 hover:text-fg data-[status=active]:font-semibold data-[status=active]:text-fg lg:h-[38px] ${
                      !pathname ? "data-[status=active]:bg-lime/[0.07]" : ""
                    } ${collapsed ? "justify-center" : "pr-2.5 pl-1"}`}
                  >
                    {active &&
                      (reduce ? (
                        <span aria-hidden className="absolute inset-0 rounded-[11px] bg-lime/[0.07]" />
                      ) : (
                        <motion.span
                          aria-hidden
                          layoutId={`nav-active-${navId}`}
                          transition={spring}
                          className="absolute inset-0 rounded-[11px] bg-lime/[0.07]"
                        />
                      ))}
                    {!collapsed && (
                      <span aria-hidden className="relative z-10 flex h-full w-4 flex-col items-center">
                        <span className={`w-px flex-1 ${i === 0 ? "" : "bg-line-2"}`} />
                        <span className="grid size-4 place-items-center rounded-full group-data-[status=active]:bg-lime/15">
                          <span className="size-[6px] rounded-full border-[1.5px] border-ring-off bg-panel group-data-[status=active]:size-2 group-data-[status=active]:border-0 group-data-[status=active]:bg-lime group-data-[status=active]:shadow-[0_0_10px_rgb(212_255_58/0.75)]" />
                        </span>
                        <span className={`w-px flex-1 ${i === items.length - 1 ? "" : "bg-line-2"}`} />
                      </span>
                    )}
                    <Icon
                      size={16}
                      strokeWidth={1.6}
                      className="relative z-10 shrink-0 text-fg-3 group-hover:text-fg-2 group-data-[status=active]:text-lime"
                    />
                    {!collapsed && <span className="relative z-10 flex-1 truncate">{item.label}</span>}
                    {!collapsed && (
                      <span className="relative z-10 shrink-0">{renderBadge(item.to, active)}</span>
                    )}
                    {collapsed && item.to === "/settings" && hasUpdate && (
                      <span
                        role="img"
                        aria-label="Update available"
                        className="absolute top-1.5 right-2.5 z-10 size-2 rounded-full bg-lime ring-2 ring-bg"
                      />
                    )}
                  </Link>
                </li>
              );
            })}
          </ul>
        </div>
      ))}
    </nav>
  );
}

function UpstreamsDock({ onNavigate }: { onNavigate?: () => void }) {
  const providers = useQuery(providersQuery);
  const list = providers.data ?? [];
  const healthy = list.filter((p) => p.health === "healthy").length;

  if (list.length === 0) return null;

  return (
    <div className="flex flex-col gap-2 px-1">
      <div className="flex items-center justify-between gap-2">
        <span className="text-[11px] font-semibold tracking-[0.08em] text-fg-3 uppercase">Upstreams</span>
        <span className="text-[11px] text-fg-3 num">
          {healthy} of {list.length} healthy
        </span>
      </div>
      <div className="flex items-center justify-between gap-1 py-0.5">
        {list.slice(0, list.length > 6 ? 5 : 6).map((p) => (
          <Link
            key={p.id}
            to="/providers"
            onClick={onNavigate}
            title={`${providerTitle(p)} · ${HEALTH_LABEL[p.health]}`}
            className="relative grid size-11 shrink-0 place-items-center rounded-[8px] transition-transform hover:scale-105 lg:size-8"
          >
            <ProviderLogo kind={p.kind} name={providerTitle(p)} profile={p.profile} size={30} />
            <span
              aria-hidden
              className={`absolute right-0 bottom-0 size-[9px] rounded-full border-2 border-[#0a0a0b] ${HEALTH_DOT[p.health]}`}
            />
          </Link>
        ))}
        {list.length > 6 && (
          <Link
            to="/providers"
            onClick={onNavigate}
            title={`View all ${list.length} upstreams`}
            className="grid size-11 shrink-0 place-items-center rounded-[8px] border border-line bg-panel-2 text-[11px] font-semibold text-fg-2 num transition-colors hover:border-line-2 hover:text-fg lg:size-8"
          >
            +{list.length - 5}
          </Link>
        )}
      </div>
    </div>
  );
}

function peerDotClass(status: string): string {
  if (status === "ok" || status === "healthy") return "bg-ok";
  if (status === "down") return "bg-bad";
  return "bg-fg-3";
}

function HostSwitch({ onNavigate }: { onNavigate?: () => void }) {
  const { caps, localCaps, host, selectHost } = useShell();
  const switchId = useId();
  const reduce = useReducedMotion() || import.meta.env.MODE === "test";
  const peers = useQuery(peersQuery);
  const peerList = peers.data ?? [];
  const activePeerId = host?.peerId ?? null;
  const fallbackLocal =
    typeof window !== "undefined" &&
    (window.location.hostname === "127.0.0.1" || window.location.hostname === "localhost")
      ? "Local"
      : (typeof window !== "undefined" ? window.location.hostname.split(".")[0] : "Local") || "Local";
  const localName =
    host?.localName || localCaps?.host_name?.trim() || caps.host_name?.trim() || fallbackLocal;
  const localTitle = `This host (${localName})`;

  function choose(peerId: string | null) {
    selectHost?.(peerId);
    onNavigate?.();
  }

  return (
    <div className="flex flex-col gap-1.5">
      {peerList.length === 0 ? (
        <div className="flex items-center justify-between gap-1 rounded-[12px] border border-line bg-panel p-1">
          <span
            title={localTitle}
            className="inline-flex h-8 min-w-0 flex-1 items-center justify-center gap-1.5 rounded-[9px] bg-line-2 px-2.5 text-xs font-semibold text-fg"
          >
            <span className="size-1.5 shrink-0 rounded-full bg-ok" />
            <span className="truncate">{localName}</span>
          </span>
          <Link
            to="/settings"
            hash="peers"
            onClick={onNavigate}
            className="inline-flex h-11 shrink-0 items-center gap-1 rounded-[9px] px-2 text-xs text-fg-3 transition-colors hover:bg-panel-2 hover:text-fg-2 lg:h-8"
            title="Add peer host in Settings"
          >
            <Plus size={12} />
            Peer
          </Link>
        </div>
      ) : (
        <fieldset
          aria-label="Host"
          className={`m-0 gap-1 rounded-[12px] border border-line bg-panel p-1 ${
            peerList.length === 1 ? "grid grid-cols-2" : "flex flex-wrap"
          }`}
        >
          <button
            type="button"
            aria-pressed={activePeerId === null}
            onClick={() => choose(null)}
            title={localTitle}
            className={`relative inline-flex h-11 min-w-0 flex-1 items-center justify-center gap-1.5 rounded-[9px] px-2 text-xs transition-colors lg:h-8 ${
              activePeerId === null ? "font-semibold text-fg" : "font-medium text-fg-3 hover:text-fg-2"
            }`}
          >
            {activePeerId === null &&
              (reduce ? (
                <span aria-hidden className="absolute inset-0 rounded-[9px] bg-line-2" />
              ) : (
                <motion.span
                  aria-hidden
                  layoutId={`host-seg-${switchId}`}
                  transition={spring}
                  className="absolute inset-0 rounded-[9px] bg-line-2"
                />
              ))}
            <span className="relative z-10 size-1.5 shrink-0 rounded-full bg-ok" />
            <span className="relative z-10 truncate">{localName}</span>
          </button>
          {peerList.map((peer) => {
            const active = activePeerId === peer.id;
            return (
              <button
                key={peer.id}
                type="button"
                aria-pressed={active}
                onClick={() => choose(peer.id)}
                title={`${peer.name} (${peer.url})`}
                className={`relative inline-flex h-11 min-w-0 flex-1 items-center justify-center gap-1.5 rounded-[9px] px-2 text-xs transition-colors lg:h-8 ${
                  active ? "font-semibold text-fg" : "font-medium text-fg-3 hover:text-fg-2"
                }`}
              >
                {active &&
                  (reduce ? (
                    <span aria-hidden className="absolute inset-0 rounded-[9px] bg-line-2" />
                  ) : (
                    <motion.span
                      aria-hidden
                      layoutId={`host-seg-${switchId}`}
                      transition={spring}
                      className="absolute inset-0 rounded-[9px] bg-line-2"
                    />
                  ))}
                <span
                  className={`relative z-10 size-1.5 shrink-0 rounded-full ${peerDotClass(peer.status)}`}
                />
                <span className="relative z-10 truncate">{peer.name}</span>
              </button>
            );
          })}
        </fieldset>
      )}
    </div>
  );
}

function SignOut({ compact }: { compact: boolean }) {
  const qc = useQueryClient();
  const navigate = useNavigate();
  const [busy, setBusy] = useState(false);
  return (
    <button
      type="button"
      disabled={busy}
      onClick={async () => {
        setBusy(true);
        try {
          await api.logout();
        } catch {
          // The cookie may already be gone; the login page is the right place either way.
        }
        qc.clear();
        await navigate({ to: "/login" });
      }}
      title="Sign out"
      aria-label="Sign out"
      className={`flex items-center gap-1.5 rounded-lg text-[11px] text-fg-3 hover:text-fg disabled:opacity-50 ${compact ? "mx-auto size-8 justify-center" : "min-h-11 px-1 py-0.5 lg:min-h-0"}`}
    >
      <LogOut size={13} />
      {!compact && "Sign out"}
    </button>
  );
}

export function Sidebar({
  collapsed,
  pathname,
  onToggle,
  onClose,
  onNavigate,
}: {
  collapsed: boolean;
  pathname?: string;
  onToggle?: () => void;
  onClose?: () => void;
  onNavigate?: () => void;
}) {
  const { caps, host, stream } = useShell();
  const { rpm } = useLiveRpm();
  const system = useQuery(systemQuery);

  return (
    <div className={`flex h-full flex-col justify-between gap-5 py-5 ${collapsed ? "px-3" : "px-3.5"}`}>
      {collapsed && (
        <span role="status" className="sr-only">
          {streamLabel(stream)}
        </span>
      )}
      <div className="flex flex-col gap-5">
        <div className={`flex items-center ${collapsed ? "flex-col gap-3" : "justify-between px-1.5"}`}>
          <Link
            to="/"
            onClick={onNavigate}
            className="flex min-h-11 items-center gap-2.5 rounded-[10px] lg:min-h-0"
            aria-label="OneBridge home"
          >
            <Mark />
            {!collapsed && <span className="text-[15px] font-semibold tracking-[-0.01em]">OneBridge</span>}
          </Link>
          {onToggle && (
            <button
              type="button"
              onClick={onToggle}
              aria-label={collapsed ? "Expand sidebar (Ctrl+B)" : "Collapse sidebar (Ctrl+B)"}
              aria-keyshortcuts="Control+B Meta+B"
              title={collapsed ? "Expand sidebar (⌘B)" : "Collapse sidebar (⌘B)"}
              className="grid size-[30px] place-items-center rounded-[9px] border border-transparent text-fg-3 transition-colors hover:border-line hover:bg-panel-2 hover:text-fg"
            >
              {collapsed ? <PanelLeftOpen size={15} /> : <PanelLeftClose size={15} />}
            </button>
          )}
          {onClose && (
            <button
              type="button"
              onClick={onClose}
              aria-label="Close menu"
              className="grid size-11 place-items-center rounded-[11px] bg-raise text-fg-3 transition-colors hover:text-fg"
            >
              <X size={16} />
            </button>
          )}
        </div>
        {!collapsed && <Pulse rpm={rpm} />}
        <Nav collapsed={collapsed} rpm={rpm} pathname={pathname} onNavigate={onNavigate} />
      </div>

      <div className="flex flex-col gap-3">
        {!collapsed && <UpstreamsDock onNavigate={onNavigate} />}
        {!collapsed ? (
          <HostSwitch onNavigate={onNavigate} />
        ) : (
          host && (
            <button
              type="button"
              onClick={onToggle}
              title={`Host: ${host.isPeer ? host.name : `This host (${host.localName})`}`}
              aria-label={`Host: ${host.isPeer ? host.name : `This host (${host.localName})`}`}
              className={`mx-auto grid size-8 place-items-center rounded-[10px] border transition-colors ${
                host.isPeer
                  ? host.down
                    ? "border-bad/40 bg-bad/10"
                    : "border-lime/40 bg-lime/10"
                  : "border-line bg-panel hover:border-line-2"
              }`}
            >
              <span
                className={`size-2 rounded-full ${
                  host.isPeer ? (host.down ? "bg-bad" : "bg-lime") : "bg-ok"
                }`}
              />
            </button>
          )
        )}
        <div
          className={`flex items-center ${collapsed ? "flex-col gap-2" : "justify-between px-1 text-[11px] text-fg-3 num"}`}
        >
          {!collapsed && <span>v{caps.version}</span>}
          <div className="flex items-center gap-2">
            {!collapsed && system.data && <span>{compactUptime(system.data.uptime_s)}</span>}
            {caps.auth !== "loopback" && <SignOut compact={collapsed} />}
          </div>
        </div>
      </div>
    </div>
  );
}
