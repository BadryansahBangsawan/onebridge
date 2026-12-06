import { useCallback, useRef } from "react";

/**
 * Wraps an async action so a second call while the first is in flight is dropped.
 * `isPending` from a mutation updates only after a render, so a fast double click
 * would otherwise send the request twice.
 */
export function useOnce<A extends unknown[]>(fn: (...args: A) => Promise<unknown>) {
  const busy = useRef(false);
  return useCallback(
    async (...args: A) => {
      if (busy.current) return;
      busy.current = true;
      try {
        await fn(...args);
      } catch {
        // The mutation keeps the error for the UI.
      } finally {
        busy.current = false;
      }
    },
    [fn],
  );
}
