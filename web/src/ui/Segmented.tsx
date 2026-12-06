import type { ReactNode } from "react";

export interface SegmentOption<T extends string> {
  value: T;
  label: ReactNode;
  badge?: ReactNode;
}

/** Single-container segmented control matching Pairdraw v2 tab & range pills. */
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
  const pad = size === "sm" ? "p-[3px] rounded-[10px]" : "p-1 rounded-[12px]";
  const btn =
    size === "sm"
      ? "h-6 px-2.5 text-[12px] rounded-[7px]"
      : fullWidth
        ? "h-[34px] px-3 text-[13px] rounded-[9px]"
        : "h-[30px] px-3 text-[12.5px] rounded-[8px]";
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
            className={`inline-flex items-center justify-center gap-1.5 whitespace-nowrap transition-colors ${
              fullWidth ? "min-w-0 flex-1" : "shrink-0"
            } ${btn} ${
              active ? "bg-line-2 font-semibold text-fg" : "font-medium text-fg-2/80 hover:text-fg"
            }`}
          >
            <span className="truncate">{opt.label}</span>
            {opt.badge !== undefined && (
              <span className={`text-[11px] num ${active ? "text-fg-2" : "text-fg-4"}`}>{opt.badge}</span>
            )}
          </button>
        );
      })}
    </div>
  );
}
