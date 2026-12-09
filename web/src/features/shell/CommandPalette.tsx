import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { Search } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { accountTitle, providerTitle } from "../../lib/entities";
import { accountsQuery, modelsQuery, providersQuery } from "../../lib/queries";
import { Dialog } from "../../ui/Dialog";
import { NAV } from "./nav";

interface JumpItem {
  id: string;
  group: string;
  label: string;
  sub?: string;
  to: "/" | "/logs" | "/usage" | "/providers" | "/accounts" | "/routing" | "/models" | "/keys" | "/settings";
}

/** Command palette (⌘K) for quick navigation across routes and live entities. */
export function CommandPalette({ open, onClose }: { open: boolean; onClose: () => void }) {
  const navigate = useNavigate();
  const [q, setQ] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const providers = useQuery(providersQuery);
  const accounts = useQuery(accountsQuery);
  const models = useQuery(modelsQuery);

  useEffect(() => {
    if (!open) {
      setQ("");
      setActiveIndex(0);
    } else {
      queueMicrotask(() => inputRef.current?.focus());
    }
  }, [open]);

  const items = useMemo<JumpItem[]>(() => {
    const out: JumpItem[] = [];
    for (const group of NAV) {
      for (const item of group.items) {
        out.push({ id: `nav:${item.to}`, group: "Pages", label: item.label, sub: item.to, to: item.to });
      }
    }
    for (const p of providers.data ?? []) {
      out.push({
        id: `provider:${p.id}`,
        group: "Providers",
        label: providerTitle(p),
        sub: p.kind,
        to: "/providers",
      });
    }
    for (const a of (accounts.data ?? []).slice(0, 20)) {
      out.push({
        id: `account:${a.id}`,
        group: "Accounts",
        label: accountTitle(a),
        sub: a.provider,
        to: "/accounts",
      });
    }
    for (const m of (models.data ?? []).slice(0, 25)) {
      out.push({
        id: `model:${m.id}`,
        group: "Models",
        label: m.display || m.id,
        sub: m.provider,
        to: "/models",
      });
    }
    const needle = q.trim().toLowerCase();
    if (!needle) return out.slice(0, 12);
    return out
      .filter((i) => i.label.toLowerCase().includes(needle) || i.sub?.toLowerCase().includes(needle))
      .slice(0, 14);
  }, [accounts.data, models.data, providers.data, q]);

  const clampedIndex = items.length > 0 ? Math.min(activeIndex, items.length - 1) : 0;

  function go(to: JumpItem["to"]) {
    onClose();
    setQ("");
    setActiveIndex(0);
    void navigate({ to });
  }

  return (
    <Dialog open={open} onClose={onClose} title="Search or jump to…" width={500}>
      <div className="flex flex-col gap-3">
        <div className="relative">
          <Search
            size={15}
            className="pointer-events-none absolute top-1/2 left-3 -translate-y-1/2 text-fg-3"
          />
          <input
            ref={inputRef}
            type="search"
            autoFocus
            value={q}
            onChange={(e) => {
              setQ(e.target.value);
              setActiveIndex(0);
            }}
            onKeyDown={(e) => {
              if (e.key === "ArrowDown" && items.length > 0) {
                e.preventDefault();
                setActiveIndex((i) => (i + 1) % items.length);
              } else if (e.key === "ArrowUp" && items.length > 0) {
                e.preventDefault();
                setActiveIndex((i) => (i - 1 + items.length) % items.length);
              } else if (e.key === "Enter" && items[clampedIndex]) {
                e.preventDefault();
                go(items[clampedIndex].to);
              }
            }}
            placeholder="Filter pages, providers, accounts, or models…"
            className="h-10 w-full rounded-xl border border-line-2 bg-panel-2 pr-3 pl-9 text-sm placeholder:text-fg-3 focus:border-lime/50 focus:outline-none"
          />
        </div>
        {items.length === 0 ? (
          <p className="py-6 text-center text-xs text-fg-3">No matching routes or resources.</p>
        ) : (
          <ul className="flex max-h-[300px] flex-col gap-1 overflow-y-auto">
            {items.map((item, idx) => (
              <li key={item.id}>
                <button
                  type="button"
                  onMouseEnter={() => setActiveIndex(idx)}
                  onClick={() => go(item.to)}
                  className={`flex w-full items-center justify-between gap-3 rounded-xl px-3 py-2 text-left transition-colors ${
                    idx === clampedIndex ? "bg-panel-2 text-fg" : "hover:bg-panel-2"
                  }`}
                >
                  <div className="min-w-0">
                    <p className="truncate text-[13px] font-medium text-fg">{item.label}</p>
                    {item.sub && <p className="truncate text-[11px] text-fg-3">{item.sub}</p>}
                  </div>
                  <span className="shrink-0 rounded-md bg-raise px-2 py-0.5 text-[10.5px] text-fg-3">
                    {item.group}
                  </span>
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>
    </Dialog>
  );
}
