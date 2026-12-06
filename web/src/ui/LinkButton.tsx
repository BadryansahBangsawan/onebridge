import { Link, type LinkProps } from "@tanstack/react-router";
import type { ReactNode } from "react";

export function LinkButton({ children, ...props }: LinkProps & { children: ReactNode }) {
  return (
    <Link
      {...props}
      className="inline-flex h-[38px] items-center gap-2 rounded-xl border border-line-2 bg-raise px-3.5 text-[13px] font-medium text-fg hover:bg-line-2"
    >
      {children}
    </Link>
  );
}
