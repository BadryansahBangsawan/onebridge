import { type ReactNode, useState } from "react";
import { ConfirmDialog } from "./ConfirmDialog";

/**
 * Guard a close action behind a "Discard changes?" confirmation while `dirty`.
 * Clean closes run `proceed` at once; dirty ones wait for the user to confirm.
 */
export function useDiscardGuard(dirty: boolean): {
  guard(proceed: () => void): void;
  dialog: ReactNode;
} {
  const [pending, setPending] = useState<(() => void) | null>(null);

  function guard(proceed: () => void) {
    if (!dirty) {
      proceed();
      return;
    }
    setPending(() => proceed);
  }

  const dialog = (
    <ConfirmDialog
      open={pending !== null}
      onClose={() => setPending(null)}
      title="Discard changes?"
      body="Your unsaved changes will be lost."
      confirmLabel="Discard"
      danger
      onConfirm={async () => {
        const proceed = pending;
        setPending(null);
        proceed?.();
      }}
    />
  );

  return { guard, dialog };
}
