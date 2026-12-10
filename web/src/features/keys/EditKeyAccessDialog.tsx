import { useMutation, useQueryClient } from "@tanstack/react-query";
import { type ApiKey, api } from "../../lib/api";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { errorText } from "../../ui/States";
import { ModelAccessField, useModelAccess } from "./ModelAccessField";

/**
 * Replaces which models one key may call (PATCH /api/admin/keys/{id}). The parent keys it by the
 * key's id, so each opened key starts from its stored list.
 */
export function EditKeyAccessDialog({ apiKey, onClose }: { apiKey: ApiKey | null; onClose: () => void }) {
  const qc = useQueryClient();
  const saved = apiKey?.allowed_models ?? [];
  const access = useModelAccess(saved);

  const save = useMutation({
    mutationFn: ({ id, allowed }: { id: string; allowed: string[] }) => api.keys.setModels(id, allowed),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["keys"] });
      onClose();
    },
  });
  const send = useOnce((id: string, allowed: string[]) => save.mutateAsync({ id, allowed }));

  const changed =
    access.draft.trim() !== "" ||
    access.entries.length !== saved.length ||
    access.entries.some((entry, i) => entry !== saved[i]);

  function submit() {
    if (!apiKey) return;
    const allowed = access.flush();
    if (allowed !== null) void send(apiKey.id, allowed);
  }

  return (
    <Dialog
      open={apiKey !== null}
      onClose={onClose}
      width={520}
      title="Model access"
      subtitle={apiKey ? <span className="font-medium text-fg-2">{apiKey.name}</span> : undefined}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button
            variant="primary"
            onClick={submit}
            disabled={!changed || save.isPending}
            busy={save.isPending}
          >
            {save.isPending ? "Saving…" : "Save"}
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-4">
        <ModelAccessField access={access} active={apiKey !== null} hideLegend />
        <p className="text-xs text-fg-3">Clients using this key see the change on their next request.</p>
        {save.isError && (
          <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
            {errorText(save.error)}
          </p>
        )}
      </div>
    </Dialog>
  );
}
