import { useMutation, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { api, type Model, type Provider } from "../../lib/api";
import { kindLabel } from "../../lib/entities";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { Field, Select } from "../../ui/Fields";
import { errorText } from "../../ui/States";

export function RunBenchDialog({
  open,
  onClose,
  models,
  providers,
  initialModel = "",
  onQueued,
}: {
  open: boolean;
  onClose: () => void;
  models: Model[];
  providers: Provider[];
  initialModel?: string;
  onQueued: (queued: number) => void;
}) {
  const qc = useQueryClient();
  const [model, setModel] = useState(initialModel);
  const [provider, setProvider] = useState("");

  const run = useMutation({
    mutationFn: () => api.bench.run({ model: model || undefined, provider: provider || undefined }),
    onSuccess: (res) => {
      void qc.invalidateQueries({ queryKey: ["bench"] });
      onQueued(res.queued);
      onClose();
    },
  });
  const send = useOnce(() => run.mutateAsync());

  function submit(e: FormEvent) {
    e.preventDefault();
    void send();
  }

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title="Run benchmark"
      subtitle="Queues one scored run per selected model inside tonight's per-provider budget."
      width={480}
      footer={
        <>
          <Button variant="ghost" onClick={onClose} disabled={run.isPending}>
            Cancel
          </Button>
          <Button
            variant="primary"
            type="submit"
            form="models-bench-run"
            disabled={run.isPending}
            busy={run.isPending}
          >
            {run.isPending ? "Queueing…" : "Queue run"}
          </Button>
        </>
      }
    >
      <form id="models-bench-run" onSubmit={submit} noValidate className="flex flex-col gap-4">
        <Field label="Model" hint="Leave on any to test every model that is new or due.">
          {(ids) => (
            <Select
              id={ids.id}
              aria-describedby={ids.described}
              value={model}
              onChange={(e) => setModel(e.target.value)}
            >
              <option value="">Any due model</option>
              {models.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.id}
                </option>
              ))}
            </Select>
          )}
        </Field>
        <Field label="Provider" hint="Leave on any to use each provider's nightly budget.">
          {(ids) => (
            <Select
              id={ids.id}
              aria-describedby={ids.described}
              value={provider}
              onChange={(e) => setProvider(e.target.value)}
            >
              <option value="">Any provider</option>
              {providers.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.display || kindLabel(p.kind)}
                </option>
              ))}
            </Select>
          )}
        </Field>
        {run.isError && (
          <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
            {errorText(run.error)}
          </p>
        )}
      </form>
    </Dialog>
  );
}
