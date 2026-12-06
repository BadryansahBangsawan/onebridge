import { Menu } from "lucide-react";
import { type ReactNode, useEffect } from "react";
import { useShell } from "../features/shell/ShellContext";

/** Page title row; on phones it carries the menu button that opens the navigation drawer. */
export function PageHeader({
  title,
  badge,
  actions,
}: {
  title: string;
  badge?: ReactNode;
  actions?: ReactNode;
}) {
  const { openDrawer } = useShell();
  useEffect(() => {
    document.title = `${title} · OneBridge`;
  }, [title]);
  return (
    <header className="mb-5 flex min-h-[38px] items-center justify-between gap-3">
      <div className="flex min-w-0 items-center gap-3.5">
        <button
          type="button"
          onClick={openDrawer}
          aria-label="Open menu"
          className="grid size-[38px] shrink-0 place-items-center rounded-xl border border-line bg-panel text-fg-2 hover:text-fg lg:hidden"
        >
          <Menu size={18} />
        </button>
        <h1 className="truncate text-[22px] font-semibold tracking-[-0.02em] lg:text-[28px]">{title}</h1>
        {badge && <div className="hidden sm:block">{badge}</div>}
      </div>
      {actions && <div className="flex shrink-0 items-center gap-2.5">{actions}</div>}
    </header>
  );
}
