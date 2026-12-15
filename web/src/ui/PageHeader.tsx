import { Menu } from "lucide-react";
import { type ReactNode, useEffect } from "react";
import { useShell } from "../features/shell/ShellContext";

/** Page title row; on phones it carries the menu button that opens the navigation drawer. */
export function PageHeader({
  title,
  count,
  badge,
  actions,
}: {
  title: string;
  count?: number | string;
  badge?: ReactNode;
  actions?: ReactNode;
}) {
  const { openDrawer, host } = useShell();
  const hostName = host?.name?.trim();
  useEffect(() => {
    document.title = hostName ? `${title} · ${hostName} · OneBridge` : `${title} · OneBridge`;
  }, [title, hostName]);
  return (
    <header className="mb-5 flex min-h-[38px] items-center justify-between gap-3">
      <div className="flex min-w-0 items-center gap-3">
        <button
          type="button"
          onClick={openDrawer}
          aria-label="Open menu"
          className="grid size-11 shrink-0 place-items-center rounded-xl border border-line bg-panel text-fg-2 hover:text-fg lg:hidden"
        >
          <Menu size={18} />
        </button>
        <div className="flex min-w-0 items-baseline gap-2.5">
          <h1 className="truncate text-[22px] font-semibold tracking-[-0.02em] lg:text-[28px]">{title}</h1>
          {count !== undefined && (
            <span className="hidden text-[15px] font-normal text-fg-3 num sm:inline">{count}</span>
          )}
        </div>
        {host?.isPeer && host.name && (
          <span
            title={`Viewing peer ${host.name}`}
            className={`inline-flex h-6 max-w-[140px] shrink-0 items-center gap-1.5 rounded-full border px-2.5 text-[12px] font-semibold whitespace-nowrap ${
              host.down ? "border-bad/30 bg-bad/10 text-bad" : "border-lime/30 bg-lime/10 text-lime"
            }`}
          >
            <span
              aria-hidden
              className={`size-1.5 shrink-0 rounded-full ${host.down ? "bg-bad" : "bg-lime"}`}
            />
            <span className="truncate">{host.name}</span>
          </span>
        )}
        {badge && <div className="hidden sm:block">{badge}</div>}
      </div>
      {actions && (
        <div className="flex shrink-0 items-center gap-2 sm:gap-2.5 [&>a]:min-h-11 [&>a]:min-w-11 [&>button]:min-h-11 [&>button]:min-w-11 sm:[&>a]:min-h-0 sm:[&>a]:min-w-0 sm:[&>button]:min-h-0 sm:[&>button]:min-w-0">
          {actions}
        </div>
      )}
    </header>
  );
}
