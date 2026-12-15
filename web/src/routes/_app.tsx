import { useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute, Outlet, redirect, useRouter, useRouterState } from "@tanstack/react-router";
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { CommandPalette } from "../features/shell/CommandPalette";
import { OfflineBanner } from "../features/shell/OfflineBanner";
import { PeerDownBanner } from "../features/shell/PeerDownBanner";
import { type ActiveHost, ShellContext } from "../features/shell/ShellContext";
import { Sidebar } from "../features/shell/Sidebar";
import { getActivePeer, isUnauthorized, setActivePeer, subscribeActivePeer } from "../lib/api";
import { capabilitiesQuery, peerCapabilitiesQuery, peersQuery } from "../lib/queries";
import { connectStream, type StreamStatus } from "../lib/stream";
import { Mark } from "../ui/Mark";
import { ErrorState } from "../ui/States";

export const Route = createFileRoute("/_app")({
  beforeLoad: async ({ context, location }) => {
    try {
      await context.queryClient.ensureQueryData(capabilitiesQuery);
    } catch (err) {
      if (isUnauthorized(err)) throw redirect({ to: "/login", search: { redirect: location.href } });
      throw err;
    }
  },
  component: AppShell,
  errorComponent: ({ error, reset }) => <Unreachable error={error} onRetry={reset} />,
  pendingComponent: Booting,
  pendingMs: 0,
  pendingMinMs: 0,
});

const COLLAPSED_KEY = "ob.sidebar.collapsed";

function useCollapsed() {
  const [collapsed, setCollapsed] = useState(() => localStorage.getItem(COLLAPSED_KEY) === "1");
  const toggle = useCallback(() => {
    setCollapsed((c) => {
      localStorage.setItem(COLLAPSED_KEY, c ? "0" : "1");
      return !c;
    });
  }, []);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "b") {
        e.preventDefault();
        toggle();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [toggle]);
  return { collapsed, toggle };
}

function fallbackLocalHost(): string {
  if (typeof window === "undefined") return "local";
  if (window.location.hostname === "127.0.0.1" || window.location.hostname === "localhost") return "local";
  return window.location.hostname.split(".")[0] || "local";
}

function isHostScopedQuery(query: { queryKey: readonly unknown[] }): boolean {
  const root = query.queryKey[0];
  return root !== "capabilities" && root !== "peers";
}

function AppShell() {
  const qc = useQueryClient();
  const { data: localCaps } = useQuery(capabilitiesQuery);
  const peers = useQuery(peersQuery);
  const activePeerId = useSyncExternalStore(subscribeActivePeer, getActivePeer);
  const [streamEpoch, setStreamEpoch] = useState(0);
  const [stream, setStream] = useState<StreamStatus>("connecting");
  const { collapsed, toggle } = useCollapsed();
  const [drawer, setDrawer] = useState(false);
  const [command, setCommand] = useState(false);
  const drawerRef = useRef<HTMLDialogElement>(null);
  const drawerInnerRef = useRef<HTMLDivElement>(null);
  const pathname = useRouterState({ select: (s) => s.location.pathname });

  const peerCaps = useQuery({
    ...peerCapabilitiesQuery(activePeerId ?? ""),
    enabled: activePeerId !== null,
  });

  // If a persisted peer was removed on the server, fall back cleanly to the local host.
  useEffect(() => {
    if (!activePeerId || !peers.data) return;
    if (!peers.data.some((p) => p.id === activePeerId)) {
      setActivePeer(null);
      qc.removeQueries({ predicate: isHostScopedQuery, type: "inactive" });
      void qc.resetQueries({ predicate: isHostScopedQuery, type: "active" });
    }
  }, [activePeerId, peers.data, qc]);

  const activePeer = useMemo(
    () => (activePeerId ? (peers.data?.find((p) => p.id === activePeerId) ?? null) : null),
    [activePeerId, peers.data],
  );

  // Sync the sidebar's peer status dot when peer capability checks flip between reachable and down.
  const activePeerStatus = activePeer?.status;
  useEffect(() => {
    if (!activePeerId) return;
    if (peerCaps.isSuccess && activePeerStatus && activePeerStatus !== "ok") {
      void qc.invalidateQueries({ queryKey: ["peers"] });
    }
    if (peerCaps.isError && activePeerStatus !== "down") {
      void qc.invalidateQueries({ queryKey: ["peers"] });
    }
  }, [activePeerId, activePeerStatus, peerCaps.isError, peerCaps.isSuccess, qc]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: streamEpoch explicitly reconnects the stream on Retry
  useEffect(() => connectStream(qc, setStream, activePeerId), [qc, activePeerId, streamEpoch]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setCommand((c) => !c);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  useEffect(() => {
    const el = drawerRef.current;
    if (!el) return;
    if (drawer && !el.open) {
      el.showModal();
      drawerInnerRef.current?.focus({ preventScroll: true });
    }
    if (!drawer && el.open) el.close();
  }, [drawer]);

  // Close the drawer on navigation and when the window grows past the phone layout.
  // biome-ignore lint/correctness/useExhaustiveDependencies: pathname is the trigger
  useEffect(() => setDrawer(false), [pathname]);
  useEffect(() => {
    const mq = window.matchMedia("(min-width: 1024px)");
    const onChange = () => mq.matches && setDrawer(false);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);

  const selectHost = useCallback(
    (nextPeerId: string | null) => {
      const normalized = nextPeerId?.trim() ? nextPeerId.trim() : null;
      if (normalized === getActivePeer()) return;
      setActivePeer(normalized);
      qc.removeQueries({ predicate: isHostScopedQuery, type: "inactive" });
      void qc.resetQueries({ predicate: isHostScopedQuery, type: "active" });
    },
    [qc],
  );

  const retryHost = useCallback(() => {
    if (!activePeerId) return;
    void qc.invalidateQueries({ queryKey: ["peers"] });
    void peerCaps.refetch();
    void qc.resetQueries({ predicate: isHostScopedQuery, type: "active" });
    setStreamEpoch((n) => n + 1);
  }, [activePeerId, peerCaps, qc]);

  const openDrawer = useCallback(() => setDrawer(true), []);
  const openCommand = useCallback(() => setCommand(true), []);
  if (!localCaps) return <Booting />;

  const localName = localCaps.host_name?.trim() || fallbackLocalHost();
  const isPeer = activePeerId !== null;
  const peerDown =
    isPeer &&
    (peerCaps.isError || (activePeer?.status === "down" && !peerCaps.isSuccess && !peerCaps.isFetching));
  const caps = isPeer && peerCaps.data ? { ...peerCaps.data, auth: localCaps.auth } : localCaps;
  const host: ActiveHost = {
    peerId: activePeerId,
    name: isPeer ? peerCaps.data?.host_name?.trim() || activePeer?.name || "" : localName,
    localName,
    isPeer,
    peer: activePeer,
    down: peerDown,
    error: peerCaps.error ?? null,
    retrying: peerCaps.isFetching,
  };

  return (
    <ShellContext.Provider
      value={{ caps, localCaps, stream, openDrawer, openCommand, host, selectHost, retryHost }}
    >
      <a
        href="#main-content"
        className="sr-only focus:not-sr-only focus:fixed focus:top-3 focus:left-3 focus:z-50 focus:rounded-xl focus:bg-lime focus:px-3.5 focus:py-2 focus:text-xs focus:font-semibold focus:text-ink"
      >
        Skip to main content
      </a>
      <CommandPalette open={command} onClose={() => setCommand(false)} />
      <div className="relative isolate flex min-h-dvh">
        <div
          aria-hidden
          className="pointer-events-none fixed top-[-260px] left-[120px] -z-10 h-[700px] w-[1000px] bg-[radial-gradient(ellipse_500px_350px_at_50%_50%,rgb(212_255_58/0.09),transparent)]"
        />
        <aside
          className={`sticky top-0 hidden h-dvh shrink-0 overflow-y-auto border-r border-line/70 transition-[width] duration-200 ease-[var(--ease-out-expo)] lg:block ${collapsed ? "w-[72px]" : "w-[232px]"}`}
        >
          <Sidebar collapsed={collapsed} pathname={pathname} onToggle={toggle} />
        </aside>
        {/* biome-ignore lint/a11y/useKeyWithClickEvents: backdrop click is a mouse shortcut; keyboard users close with Escape (onCancel) */}
        <dialog
          ref={drawerRef}
          aria-label="Menu"
          onCancel={(e) => {
            e.preventDefault();
            setDrawer(false);
          }}
          onClick={(e) => {
            if (e.target === e.currentTarget) setDrawer(false);
          }}
          className="m-0 h-dvh max-h-none w-[min(308px,86vw)] max-w-none bg-transparent p-2.5 text-fg backdrop:bg-black/45 backdrop:backdrop-blur-none open:animate-[drawer-in_220ms_var(--ease-out-expo)] lg:hidden"
        >
          <div
            ref={drawerInnerRef}
            tabIndex={-1}
            className="h-full overflow-y-auto rounded-[28px] border border-[#2a2a2f] bg-panel shadow-[0_24px_60px_rgba(0,0,0,0.69)] outline-none"
          >
            <Sidebar
              collapsed={false}
              pathname={pathname}
              onClose={() => setDrawer(false)}
              onNavigate={() => setDrawer(false)}
            />
          </div>
        </dialog>
        <main id="main-content" className="min-w-0 flex-1 px-4 pt-4 pb-8 sm:px-6 lg:px-8 lg:pt-[22px]">
          <div className="mx-auto w-full max-w-[1280px]">
            <OfflineBanner />
            <PeerDownBanner />
          </div>
          <Outlet />
        </main>
      </div>
    </ShellContext.Provider>
  );
}

function Booting() {
  return (
    <div className="grid min-h-dvh place-items-center" role="status" aria-label="Loading OneBridge">
      <div className="animate-pulse">
        <Mark size={36} />
      </div>
    </div>
  );
}

function Unreachable({ error, onRetry }: { error: unknown; onRetry: () => void }) {
  const qc = useQueryClient();
  const router = useRouter();
  useEffect(() => {
    document.title = "Can't reach OneBridge";
  }, []);
  return (
    <main className="grid min-h-dvh place-items-center p-6">
      <div className="panel w-full max-w-md">
        <ErrorState
          error={error}
          onRetry={() => {
            onRetry();
            void qc.resetQueries({ queryKey: ["capabilities"] }).then(() => router.invalidate());
          }}
        />
      </div>
    </main>
  );
}
