import { createContext, useContext } from "react";
import type { Capabilities, Peer } from "../../lib/api";
import type { StreamStatus } from "../../lib/stream";

export interface ActiveHost {
  peerId: string | null;
  name: string;
  localName: string;
  isPeer: boolean;
  peer: Peer | null;
  down: boolean;
  error: unknown;
  retrying: boolean;
}

export interface Shell {
  caps: Capabilities;
  localCaps?: Capabilities;
  stream: StreamStatus;
  openDrawer: () => void;
  openCommand: () => void;
  host?: ActiveHost;
  selectHost?: (peerId: string | null) => void;
  retryHost?: () => void;
}

export const ShellContext = createContext<Shell | null>(null);

export function useShell(): Shell {
  const ctx = useContext(ShellContext);
  if (!ctx) throw new Error("useShell outside the app shell");
  return ctx;
}
