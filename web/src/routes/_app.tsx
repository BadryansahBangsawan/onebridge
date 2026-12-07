import { useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute, Outlet, redirect, useRouterState } from "@tanstack/react-router";
import { useCallback, useEffect, useRef, useState } from "react";
import { CommandPalette } from "../features/shell/CommandPalette";
import { OfflineBanner } from "../features/shell/OfflineBanner";
import { ShellContext } from "../features/shell/ShellContext";
import { Sidebar } from "../features/shell/Sidebar";
import { isUnauthorized } from "../lib/api";
import { capabilitiesQuery } from "../lib/queries";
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

function AppShell() {
  const qc = useQueryClient();
  const { data: caps } = useQuery(capabilitiesQuery);
  const [stream, setStream] = useState<StreamStatus>("connecting");
  const { collapsed, toggle } = useCollapsed();
  const [drawer, setDrawer] = useState(false);
  const [command, setCommand] = useState(false);
  const drawerRef = useRef<HTMLDialogElement>(null);
  const drawerInnerRef = useRef<HTMLDivElement>(null);
  const pathname = useRouterState({ select: (s) => s.location.pathname });

  useEffect(() => connectStream(qc, setStream), [qc]);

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

  const openDrawer = useCallback(() => setDrawer(true), []);
  const openCommand = useCallback(() => setCommand(true), []);
  if (!caps) return <Booting />;

  return (
    <ShellContext.Provider value={{ caps, stream, openDrawer, openCommand }}>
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
          className={`sticky top-0 hidden h-dvh shrink-0 overflow-y-auto transition-[width] duration-200 ease-[var(--ease-out-expo)] lg:block ${collapsed ? "w-[72px]" : "w-[232px]"}`}
        >
          <Sidebar collapsed={collapsed} onToggle={toggle} />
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
            <Sidebar collapsed={false} onClose={() => setDrawer(false)} onNavigate={() => setDrawer(false)} />
          </div>
        </dialog>
        <main id="main-content" className="min-w-0 flex-1 px-4 pt-4 pb-8 sm:px-6 lg:px-8 lg:pt-[22px]">
          <div className="mx-auto w-full max-w-[1280px]">
            <OfflineBanner />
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
  useEffect(() => {
    document.title = "Can't reach OneBridge";
  }, []);
  return (
    <main className="grid min-h-dvh place-items-center p-6">
      <div className="panel w-full max-w-md">
        <ErrorState
          error={error}
          onRetry={() => {
            void qc.resetQueries({ queryKey: ["capabilities"] });
            onRetry();
          }}
        />
      </div>
    </main>
  );
}
