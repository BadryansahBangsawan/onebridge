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
  className = "",
}: {
  options: readonly SegmentOption<T>[];
  value: T;
  onChange: (value: T) => void;
  ariaLabel?: string;
  size?: "sm" | "md";
  className?: string;
}) {
  const pad = size === "sm" ? "p-[3px] rounded-[10px]" : "p-1 rounded-[12px]";
  const btn =
    size === "sm" ? "h-7 px-2.5 text-[12px] rounded-[7px]" : "h-[30px] px-3 text-[12.5px] rounded-[8px]";

  return (
    <div
      role="tablist"
      aria-label={ariaLabel}
      className={`inline-flex max-w-full items-center overflow-x-auto border border-line bg-panel ${pad} ${className}`}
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
            className={`inline-flex shrink-0 items-center gap-1.5 font-medium whitespace-nowrap transition-colors ${btn} ${
              active ? "bg-line-2 text-fg shadow-xs" : "text-fg-3 hover:text-fg-2"
            }`}
          >
            <span>{opt.label}</span>
            {opt.badge !== undefined && (
              <span className={`text-[11px] num ${active ? "text-fg-2" : "text-fg-4"}`}>{opt.badge}</span>
            )}
          </button>
        );
      })}
    </div>
  );
}
