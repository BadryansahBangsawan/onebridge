import { useBlocker } from "@tanstack/react-router";
import { type ReactNode, useCallback } from "react";
import { ConfirmDialog } from "./ConfirmDialog";

/**
 * Ask before leaving the current route while `dirty`, covering links, router
 * navigation, browser Back/Forward, and reload or tab close. Clean forms never
 * block, and a redirect to /login (401) always goes through.
 */
export function useRouteDiscardGuard(dirty: boolean): ReactNode {
  const shouldBlockFn = useCallback(
    ({ current, next }: { current: { pathname: string }; next: { pathname: string } }) =>
      dirty && next.pathname !== "/login" && next.pathname !== current.pathname,
    [dirty],
  );
  const blocker = useBlocker({
    shouldBlockFn,
    enableBeforeUnload: dirty,
    disabled: !dirty,
    withResolver: true,
  });

  return (
    <ConfirmDialog
      open={blocker.status === "blocked"}
      onClose={() => blocker.reset?.()}
      title="Discard changes?"
      body="Your unsaved changes will be lost."
      confirmLabel="Discard"
      danger
      onConfirm={async () => {
        blocker.proceed?.();
      }}
    />
  );
}
