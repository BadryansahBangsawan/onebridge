import type { ReactNode } from "react";

/** Width cap shared by every page so wide monitors keep the comp's proportions. */
export function Page({ children }: { children: ReactNode }) {
  return <div className="mx-auto w-full max-w-[1280px]">{children}</div>;
}
