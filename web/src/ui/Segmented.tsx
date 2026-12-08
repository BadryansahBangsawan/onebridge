import { type ReactNode, useId } from "react";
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
  const pad = size === "sm" ? "p-[3px] rounded-[10px]" : "p-1 rounded-[12px]";
  const radius = size === "sm" ? "rounded-[7px]" : fullWidth ? "rounded-[9px]" : "rounded-[8px]";
  const btn =
    size === "sm"
      ? `h-6 px-2.5 text-[12px] ${radius}`
      : fullWidth
        ? `h-[34px] px-2.5 text-[12.5px] ${radius}`
        : `h-[30px] px-3 text-[12.5px] ${radius}`;
  const shell = surface === "inset" ? "border border-line-2 bg-panel-2" : "border border-line bg-panel";

  return (
    <div
      role="tablist"
      aria-label={ariaLabel}
      className={`${fullWidth ? "flex w-full gap-1" : "inline-flex max-w-full gap-0.5"} items-center overflow-x-auto ${shell} ${pad} ${className}`}
    >
      {options.map((opt) => {
        const active = opt.value === value;
        return (
          <button
            key={opt.value}
            type="button"
            role="tab"
            aria-selected={active}
            onClick={() => onChange(opt.value)}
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
  );
}
