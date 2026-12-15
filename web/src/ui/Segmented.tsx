import { type KeyboardEvent, type ReactNode, useEffect, useId, useRef, useState } from "react";
import { motion, spring, useReducedMotion } from "./motion";

export interface SegmentOption<T extends string> {
  value: T;
  label: ReactNode;
  badge?: ReactNode;
}

/** Single-container segmented control with spring-gliding active pill indicator. */
export function Segmented<T extends string>({
  options,
  value,
  onChange,
  ariaLabel,
  size = "md",
  surface = "panel",
  fullWidth = false,
  className = "",
}: {
  options: readonly SegmentOption<T>[];
  value: T;
  onChange: (value: T) => void;
  ariaLabel?: string;
  size?: "sm" | "md";
  surface?: "panel" | "inset";
  fullWidth?: boolean;
  className?: string;
}) {
  const layoutGroupId = useId();
  const reduce = useReducedMotion() || import.meta.env.MODE === "test";
  const listRef = useRef<HTMLDivElement>(null);
  const tabRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const [overflow, setOverflow] = useState({ left: false, right: false });
  const stretch = fullWidth || className.split(/\s+/).includes("w-full");

  useEffect(() => {
    const el = listRef.current;
    if (!el) return;
    if (options.length === 0) {
      setOverflow({ left: false, right: false });
      return;
    }
    const update = () => {
      const max = el.scrollWidth - el.clientWidth;
      const next = { left: el.scrollLeft > 1, right: max - el.scrollLeft > 1 };
      setOverflow((prev) => (prev.left === next.left && prev.right === next.right ? prev : next));
    };
    update();
    el.addEventListener("scroll", update, { passive: true });
    window.addEventListener("resize", update);
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(update);
    observer?.observe(el);
    return () => {
      el.removeEventListener("scroll", update);
      window.removeEventListener("resize", update);
      observer?.disconnect();
    };
  }, [options.length]);

  const pad = size === "sm" ? "p-[3px] rounded-[10px]" : "p-1 rounded-[12px]";
  const radius = size === "sm" ? "rounded-[7px]" : fullWidth ? "rounded-[9px]" : "rounded-[8px]";
  const btn =
    size === "sm"
      ? `h-11 px-2.5 text-[12px] lg:h-6 ${radius}`
      : fullWidth
        ? `h-11 px-2.5 text-[12.5px] lg:h-[34px] ${radius}`
        : `h-11 px-3 text-[12.5px] lg:h-[30px] ${radius}`;
  const shell = surface === "inset" ? "border border-line-2 bg-panel-2" : "border border-line bg-panel";
  const selectedIndex = options.findIndex((opt) => opt.value === value);
  const tabbable = Math.max(selectedIndex, 0);
  const edge = surface === "inset" ? "var(--color-panel-2)" : "var(--color-panel)";

  function move(e: KeyboardEvent<HTMLButtonElement>, index: number) {
    if (options.length === 0) return;
    let next = index;
    if (e.key === "ArrowRight") next = (index + 1) % options.length;
    else if (e.key === "ArrowLeft") next = (index - 1 + options.length) % options.length;
    else if (e.key === "Home") next = 0;
    else if (e.key === "End") next = options.length - 1;
    else return;
    e.preventDefault();
    const option = options[next];
    if (!option) return;
    onChange(option.value);
    tabRefs.current[next]?.focus();
  }

  return (
    <div className={`relative max-w-full ${stretch ? "w-full" : "inline-flex"} ${className}`}>
      <div
        ref={listRef}
        role="tablist"
        aria-label={ariaLabel}
        className={`${stretch ? "flex w-full gap-1" : "inline-flex max-w-full gap-0.5"} items-center overflow-x-auto ${shell} ${pad}`}
      >
        {options.map((opt, index) => {
          const active = opt.value === value;
          return (
            <button
              key={opt.value}
              ref={(el) => {
                tabRefs.current[index] = el;
              }}
              type="button"
              role="tab"
              aria-selected={active}
              tabIndex={index === tabbable ? 0 : -1}
              onClick={() => onChange(opt.value)}
              onKeyDown={(e) => move(e, index)}
              className={`relative inline-flex items-center justify-center gap-1.5 whitespace-nowrap transition-colors ${
                fullWidth ? "flex-auto" : "shrink-0"
              } ${btn} ${active ? "font-semibold text-fg" : "font-medium text-fg-2/80 hover:text-fg"}`}
            >
              {active &&
                (reduce ? (
                  <span aria-hidden className={`absolute inset-0 bg-line-2 ${radius}`} />
                ) : (
                  <motion.span
                    aria-hidden
                    layoutId={`seg-${layoutGroupId}`}
                    transition={spring}
                    className={`absolute inset-0 bg-line-2 ${radius}`}
                  />
                ))}
              <span className="relative z-10 truncate">{opt.label}</span>
              {opt.badge !== undefined && (
                <span className={`relative z-10 text-[11px] num ${active ? "text-fg-2" : "text-fg-4"}`}>
                  {opt.badge}
                </span>
              )}
            </button>
          );
        })}
      </div>
      {overflow.left && (
        <span
          aria-hidden
          data-overflow="left"
          className="pointer-events-none absolute inset-y-0 left-0 w-8"
          style={{ backgroundImage: `linear-gradient(to right, ${edge}, transparent)` }}
        />
      )}
      {overflow.right && (
        <span
          aria-hidden
          data-overflow="right"
          className="pointer-events-none absolute inset-y-0 right-0 w-8"
          style={{ backgroundImage: `linear-gradient(to left, ${edge}, transparent)` }}
        />
      )}
    </div>
  );
}
