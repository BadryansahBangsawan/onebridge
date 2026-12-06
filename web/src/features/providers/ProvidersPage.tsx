import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Plug, Plus } from "lucide-react";
import { useState } from "react";
import { api, type Provider } from "../../lib/api";
import { providersQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { Empty, ErrorState, Skeleton } from "../../ui/States";
import { AddProviderDialog } from "./AddProviderDialog";
import { ProviderCard } from "./ProviderCard";
import { ProviderSettingsDialog } from "./ProviderSettingsDialog";

export function ProvidersPage() {
  const providers = useQuery(providersQuery);
  const qc = useQueryClient();
  const [adding, setAdding] = useState(false);
  const [configuring, setConfiguring] = useState<Provider | null>(null);
  const [deleting, setDeleting] = useState<Provider | null>(null);

  const remove = useMutation({
    mutationFn: (id: string) => api.providers.remove(id),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["providers"] });
      void qc.invalidateQueries({ queryKey: ["models"] });
    },
  });

  const addButton = (
    <Button variant="primary" size="sm" onClick={() => setAdding(true)}>
      <Plus size={14} />
      Add provider
    </Button>
  );

  return (
    <Page>
      <PageHeader
        title="Providers"
        badge={providers.data && <span className="text-[15px] text-fg-3 num">{providers.data.length}</span>}
        actions={providers.data && providers.data.length > 0 ? addButton : undefined}
      />

      {providers.isPending && (
        <div
          className="grid gap-4 md:grid-cols-2 xl:grid-cols-4"
          role="status"
          aria-label="Loading providers"
        >
          {[0, 1, 2, 3].map((i) => (
            <Skeleton key={i} className="h-[360px]" />
          ))}
        </div>
      )}

      {providers.isError && (
        <section className="panel">
          <ErrorState
            error={providers.error}
            onRetry={() => providers.refetch()}
            retrying={providers.isFetching}
          />
        </section>
      )}

      {providers.data?.length === 0 && (
        <section className="panel">
          <Empty icon={<Plug size={20} />} title="No providers set up" action={addButton}>
            Providers appear here once they are enabled on this host. You can also register any
            OpenAI-compatible upstream.
          </Empty>
        </section>
      )}

      {providers.data && providers.data.length > 0 && (
        <div className="grid gap-4 md:grid-cols-2 xl:grid-cols-4">
          {providers.data.map((p) => (
            <ProviderCard
              key={p.id}
              provider={p}
              onConfigure={() => setConfiguring(p)}
              onDelete={() => setDeleting(p)}
            />
          ))}
        </div>
      )}

      <AddProviderDialog open={adding} onClose={() => setAdding(false)} />
      <ProviderSettingsDialog provider={configuring} onClose={() => setConfiguring(null)} />
      <ConfirmDialog
        open={deleting !== null}
        onClose={() => setDeleting(null)}
        title="Delete provider"
        confirmLabel="Delete provider"
        body={
          <>
            Remove <span className="font-semibold text-fg">{deleting?.display || deleting?.id}</span> and stop
            serving <span className="num">/p/{deleting?.id}/v1</span>? Accounts on this instance stop working
            until it is added again.
          </>
        }
        onConfirm={() => (deleting ? remove.mutateAsync(deleting.id) : Promise.resolve())}
      />
    </Page>
  );
}
