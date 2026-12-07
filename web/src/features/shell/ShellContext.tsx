import { createContext, useContext } from "react";
import type { Capabilities } from "../../lib/api";
import type { StreamStatus } from "../../lib/stream";

export interface Shell {
  caps: Capabilities;
  stream: StreamStatus;
  openDrawer: () => void;
  openCommand: () => void;
}

export const ShellContext = createContext<Shell | null>(null);

export function useShell(): Shell {
  const ctx = useContext(ShellContext);
  if (!ctx) throw new Error("useShell outside the app shell");
  return ctx;
}
