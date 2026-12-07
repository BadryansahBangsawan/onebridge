import type { ButtonHTMLAttributes, ReactNode } from "react";

type Variant = "primary" | "secondary" | "ghost" | "danger";
type Size = "md" | "sm" | "icon";

const VARIANT: Record<Variant, string> = {
  primary: "bg-lime text-ink font-semibold hover:bg-lime-hover",
  secondary: "bg-panel text-fg font-medium border border-line hover:bg-panel-2 hover:border-line-2",
  ghost: "text-fg-2 hover:text-fg hover:bg-panel-2",
  danger: "bg-bad/12 text-bad font-medium border border-bad/25 hover:bg-bad/20",
};

const SIZE: Record<Size, string> = {
  md: "h-[38px] px-3.5 gap-2 text-[13px] rounded-xl",
  sm: "h-8 px-3 gap-1.5 text-xs rounded-[10px]",
  icon: "size-[38px] p-0 rounded-xl",
};

export function Button({
  variant = "secondary",
  size = "md",
  className = "",
  type = "button",
  busy = false,
  children,
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: Variant;
  size?: Size;
  busy?: boolean;
  children: ReactNode;
}) {
  const startsHidden = /(^|\s)hidden(\s|$)/.test(className);
  const baseLayout = startsHidden
    ? "shrink-0 items-center justify-center whitespace-nowrap transition-colors duration-150 disabled:cursor-not-allowed disabled:opacity-50"
    : "inline-flex shrink-0 items-center justify-center whitespace-nowrap transition-colors duration-150 disabled:cursor-not-allowed disabled:opacity-50";

  return (
    <button
      type={type}
      aria-busy={busy || undefined}
      className={`${baseLayout} ${VARIANT[variant]} ${SIZE[size]} ${className}`}
      {...rest}
    >
      {children}
    </button>
  );
}
