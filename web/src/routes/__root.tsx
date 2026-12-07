import type { QueryClient } from "@tanstack/react-query";
import { createRootRouteWithContext, Link, Outlet } from "@tanstack/react-router";
import { useEffect } from "react";
import { Mark } from "../ui/Mark";

export const Route = createRootRouteWithContext<{ queryClient: QueryClient }>()({
  component: Outlet,
  notFoundComponent: NotFound,
});

function NotFound() {
  useEffect(() => {
    document.title = "Not found · OneBridge";
  }, []);
  return (
    <main className="grid min-h-dvh place-items-center p-6">
      <div className="panel flex w-full max-w-[400px] flex-col items-center p-7 text-center">
        <div className="flex items-center gap-2.5">
          <Mark size={36} />
          <span className="rounded-lg bg-panel-2 px-2 py-0.5 text-xs font-semibold text-fg-2 num">404</span>
        </div>
        <h1 className="mt-6 text-2xl font-semibold">This page doesn't exist</h1>
        <p className="mt-2 text-sm text-fg-2">The link may be old, or the address has a typo.</p>
        <Link
          to="/"
          className="mt-6 inline-flex h-[38px] items-center rounded-xl bg-lime px-4 text-[13px] font-semibold text-ink hover:bg-lime-hover"
        >
          Go to Overview
        </Link>
      </div>
    </main>
  );
}
