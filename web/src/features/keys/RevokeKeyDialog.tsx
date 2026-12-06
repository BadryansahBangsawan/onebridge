import { useMutation, useQueryClient } from "@tanstack/react-query";
import { type ApiKey, api } from "../../lib/api";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { errorText } from "../../ui/States";

export function RevokeKeyDialog({ apiKey, onClose }: { apiKey: ApiKey | null; onClose: () => void }) {
  const qc = useQueryClient();
  const revoke = useMutation({
    mutationFn: (id: string) => api.keys.revoke(id),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["keys"] });
      close();
    },
  });

  const send = useOnce((id: string) => revoke.mutateAsync(id));

  function close() {
    onClose();
    setTimeout(() => revoke.reset(), 200);
  }

  return (
    <Dialog
      open={apiKey !== null}
      onClose={close}
      width={440}
      title="Revoke API key"
      footer={
        <>
          <Button variant="ghost" onClick={close}>
            Cancel
          </Button>
          <Button
            variant="danger"
            disabled={revoke.isPending}
            busy={revoke.isPending}
            onClick={() => apiKey && send(apiKey.id)}
          >
            {revoke.isPending ? "Revoking…" : "Revoke key"}
          </Button>
        </>
      }
    >
      <p className="text-sm leading-relaxed text-fg-2">
        Clients using <span className="font-semibold text-fg">{apiKey?.name}</span> stop working right away.
        This can't be undone.
      </p>
      {revoke.isError && (
        <p role="alert" className="mt-4 rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
          {errorText(revoke.error)}
        </p>
      )}
    </Dialog>
  );
}
