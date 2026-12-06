import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { Check, Copy, LogOut, PanelLeftClose, PanelLeftOpen, X } from "lucide-react";
import { useEffect, useState } from "react";
import { api } from "../../lib/api";
import { formatMs } from "../../lib/entities";
import { compact } from "../../lib/observe";
import { overviewQuery } from "../../lib/queries";
import { type StreamStatus, subscribeRequests } from "../../lib/stream";
import { Sparkline } from "../../ui/Chart";
import { Mark } from "../../ui/Mark";
import { requestsPerMinute, sparkValues } from "../overview/derive";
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
  connecting: "bg-fg-3",
  live: "bg-ok",
  reconnecting: "bg-warn",
  down: "bg-bad",
};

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

function Pulse() {
  const { caps, stream } = useShell();
  const { state, copy } = useCopy();
  const overview = useQuery(overviewQuery);
  const [live, setLive] = useState(0);

  // Count requests since the overview snapshot; the next poll resets the counter.
  useEffect(() => subscribeRequests(() => setLive((n) => n + 1)), []);
  // biome-ignore lint/correctness/useExhaustiveDependencies: resetting on a new snapshot is the point
  useEffect(() => setLive(0), [overview.dataUpdatedAt]);

  const rpm = requestsPerMinute(overview.data) + live;
  const ttft = overview.data?.today.ttft_p50_ms;
  const spark = sparkValues(overview.data);

  return (
    <div className="flex flex-col gap-2.5 rounded-[18px] border border-line bg-panel p-3.5">
      <div className="flex items-center gap-[7px]">
        <StreamDot status={stream} />
        <span className="text-[13px] font-semibold">{STREAM_LABEL[stream]}</span>
      </div>
      <div className="grid grid-cols-2 gap-2">
        <div>
          <p className="text-[10px] tracking-[0.04em] text-fg-3 uppercase">Req/min</p>
          <p className="mt-0.5 text-[17px] leading-none font-semibold num">
            {overview.isPending ? "—" : compact(rpm)}
          </p>
        </div>
        <div>
          <p className="text-[10px] tracking-[0.04em] text-fg-3 uppercase">TTFT</p>
          <p className="mt-0.5 text-[17px] leading-none font-semibold num">
            {ttft == null ? "—" : formatMs(ttft)}
          </p>
        </div>
      </div>
      <div className="h-[26px]" aria-hidden>
        {spark.length > 1 && <Sparkline values={spark} width={200} height={26} className="w-full" />}
      </div>
      <button
        type="button"
        onClick={() => copy(caps.api_base)}
        className="group flex h-[30px] items-center gap-2 rounded-[10px] bg-panel-2 px-2.5 text-left hover:bg-raise"
        aria-label={`Copy endpoint ${caps.api_base}`}
      >
        <span className="min-w-0 flex-1 truncate text-xs text-fg-2 num">
          {caps.api_base.replace(/^https?:\/\//, "")}
        </span>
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

function Nav({ collapsed, onNavigate }: { collapsed: boolean; onNavigate?: () => void }) {
  return (
    <nav aria-label="Main" className="flex flex-col gap-3.5">
      {NAV.map(({ section, items }) => (
        <div key={section} className="flex flex-col gap-1">
          {collapsed ? (
            <div className="mx-auto my-1 h-px w-6 bg-line-2" aria-hidden />
          ) : (
            <p className="px-2.5 text-[10px] font-semibold tracking-[0.08em] text-fg-3 uppercase">
              {section}
            </p>
          )}
          <ul>
            {items.map((item, i) => {
              const Icon = item.icon;
              return (
                <li key={item.to}>
                  <Link
                    to={item.to}
                    onClick={onNavigate}
                    activeOptions={{ exact: item.to === "/" }}
                    title={collapsed ? item.label : undefined}
                    aria-label={collapsed ? item.label : undefined}
                    className={`group flex h-[38px] items-center gap-2.5 rounded-[11px] text-[13px] text-fg-2 transition-colors duration-150 hover:bg-panel-2 hover:text-fg data-[status=active]:bg-lime/[0.07] data-[status=active]:font-semibold data-[status=active]:text-fg ${collapsed ? "justify-center" : "pr-2.5 pl-1"}`}
                  >
                    {!collapsed && (
                      <span aria-hidden className="flex h-full w-4 flex-col items-center">
                        <span className={`w-0.5 flex-1 ${i === 0 ? "" : "bg-line-2"}`} />
                        <span className="grid size-4 place-items-center rounded-full group-data-[status=active]:bg-lime/10">
                          <span className="size-[7px] rounded-full border-[1.5px] border-ring-off bg-panel group-data-[status=active]:size-2 group-data-[status=active]:border-0 group-data-[status=active]:bg-lime group-data-[status=active]:shadow-[0_0_10px_rgb(212_255_58/0.6)]" />
                        </span>
                        <span className={`w-0.5 flex-1 ${i === items.length - 1 ? "" : "bg-line-2"}`} />
                      </span>
                    )}
                    <Icon
                      size={16}
                      strokeWidth={1.6}
                      className="shrink-0 text-fg-3 group-hover:text-fg-2 group-data-[status=active]:text-lime"
                    />
                    {!collapsed && <span className="flex-1 truncate">{item.label}</span>}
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
      className={`flex items-center gap-1.5 rounded-lg text-[11px] text-fg-3 hover:text-fg disabled:opacity-50 ${compact ? "mx-auto size-8 justify-center" : "px-1 py-0.5"}`}
    >
      <LogOut size={13} />
      {!compact && "Sign out"}
    </button>
  );
}

export function Sidebar({
  collapsed,
  onToggle,
  onClose,
  onNavigate,
}: {
  collapsed: boolean;
  onToggle?: () => void;
  onClose?: () => void;
  onNavigate?: () => void;
}) {
  const { caps } = useShell();
  return (
    <div className={`flex h-full flex-col justify-between gap-6 py-5 ${collapsed ? "px-3" : "px-3.5"}`}>
      <div className="flex flex-col gap-5">
        <div className={`flex items-center ${collapsed ? "flex-col gap-3" : "justify-between px-1.5"}`}>
          <Link
            to="/"
            onClick={onNavigate}
            className="flex items-center gap-2.5 rounded-[10px]"
            aria-label="OneBridge home"
          >
            <Mark />
            {!collapsed && <span className="text-base font-semibold">OneBridge</span>}
          </Link>
          {onToggle && (
            <button
              type="button"
              onClick={onToggle}
              aria-label={collapsed ? "Expand sidebar (Ctrl+B)" : "Collapse sidebar (Ctrl+B)"}
              aria-keyshortcuts="Control+B Meta+B"
              title={collapsed ? "Expand sidebar (⌘B)" : "Collapse sidebar (⌘B)"}
              className="grid size-[30px] place-items-center rounded-[9px] text-fg-3 hover:bg-panel-2 hover:text-fg"
            >
              {collapsed ? <PanelLeftOpen size={16} /> : <PanelLeftClose size={16} />}
            </button>
          )}
          {onClose && (
            <button
              type="button"
              onClick={onClose}
              aria-label="Close menu"
              className="grid size-9 place-items-center rounded-xl border border-line-2 bg-panel-2 text-fg-2 hover:text-fg"
            >
              <X size={16} />
            </button>
          )}
        </div>
        {!collapsed && <Pulse />}
        <Nav collapsed={collapsed} onNavigate={onNavigate} />
      </div>
      <div className={`flex items-center ${collapsed ? "flex-col gap-2" : "justify-between px-1.5"}`}>
        {!collapsed && <span className="text-[11px] text-fg-3 num">v{caps.version}</span>}
        {caps.auth !== "loopback" && <SignOut compact={collapsed} />}
      </div>
    </div>
  );
}
