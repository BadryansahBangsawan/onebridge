import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Check, Copy, TriangleAlert } from "lucide-react";
import { useState } from "react";
import { adminExtras } from "../../lib/adminExtras";
import type { ApiKey, CreatedKey } from "../../lib/api";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { errorText } from "../../ui/States";
import { useCopy } from "../shell/clipboard";

export function RotateKeyDialog({ apiKey, onClose }: { apiKey: ApiKey | null; onClose: () => void }) {
  const qc = useQueryClient();
  const [rotated, setRotated] = useState<CreatedKey | null>(null);
  const { state: copyState, copy } = useCopy();

  const rotate = useMutation({
    mutationFn: (id: string) => adminExtras.keys.rotate(id),
    onSuccess: (res) => {
      setRotated(res);
      void qc.invalidateQueries({ queryKey: ["keys"] });
    },
  });

  const send = useOnce((id: string) => rotate.mutateAsync(id));

  function close() {
    onClose();
    // Reset after the close animation so the rotated token never flashes back into confirmation text.
    setTimeout(() => {
      setRotated(null);
      rotate.reset();
    }, 200);
  }

  if (rotated) {
    return (
      <Dialog
        open={apiKey !== null}
        onClose={close}
        width={480}
        title="Key rotated"
        footer={
          <Button variant="primary" onClick={close}>
            Done
          </Button>
        }
      >
        <p className="flex items-start gap-2 text-[13px] text-warn">
          <TriangleAlert size={15} className="mt-0.5 shrink-0" />
          Copy it now. The previous token for{" "}
          <span className="font-semibold text-fg">{rotated.key.name}</span> was revoked, and this is the only
          time the new token is shown.
        </p>
        <div className="mt-4 flex items-center gap-2 rounded-xl border border-line-2 bg-panel-2 p-1.5 pl-3">
          <code className="min-w-0 flex-1 truncate text-[13px] num" title={rotated.token}>
            {rotated.token}
          </code>
          <Button size="sm" variant="primary" onClick={() => copy(rotated.token)}>
            {copyState === "copied" ? <Check size={14} /> : <Copy size={14} />}
            <span aria-live="polite">{copyState === "copied" ? "Copied" : "Copy"}</span>
          </Button>
        </div>
      </Dialog>
    );
  }

  return (
    <Dialog
      open={apiKey !== null}
      onClose={close}
      width={440}
      title="Rotate API key"
      footer={
        <>
          <Button variant="ghost" onClick={close} disabled={rotate.isPending}>
            Cancel
          </Button>
          <Button
            variant="primary"
            disabled={rotate.isPending}
            busy={rotate.isPending}
            onClick={() => apiKey && void send(apiKey.id)}
          >
            {rotate.isPending ? "Rotating…" : "Rotate key"}
          </Button>
        </>
      }
    >
      <p className="text-sm leading-relaxed text-fg-2">
        Rotating <span className="font-semibold text-fg">{apiKey?.name}</span> issues a new token with the
        same scopes and revokes the old one right away. Clients using the old token will stop working until
        updated.
      </p>
      {rotate.isError && (
        <p role="alert" className="mt-4 rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
          {errorText(rotate.error)}
        </p>
      )}
    </Dialog>
  );
}
