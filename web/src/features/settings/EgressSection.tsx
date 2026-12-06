import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { api, type EgressSettings } from "../../lib/api";
import { kindLabel } from "../../lib/entities";
import { providersQuery, settingQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
import { TextInput } from "../../ui/Fields";
import { Skeleton } from "../../ui/States";
import { type EgressEdit, egressProviders, egressWrite, proxyUrlError } from "./form";
import { FormFooter, LoadError, Section } from "./Section";

export function EgressSection() {
  const egress = useQuery(settingQuery("egress"));
  const providers = useQuery(providersQuery);
  return (
    <Section
      id="egress"
      title="Egress"
      description="Send a provider's upstream traffic through a proxy. Only providers you touch are sent."
      className="xl:col-span-2"
    >
      {egress.isPending ? (
        <Skeleton className="h-24" />
      ) : egress.isError ? (
        <LoadError error={egress.error} onRetry={() => egress.refetch()} retrying={egress.isFetching} />
      ) : (
        <EgressForm
          initial={egress.data}
          providers={egressProviders([...new Set((providers.data ?? []).map((p) => p.kind))], egress.data)}
        />
      )}
    </Section>
  );
}

function EgressForm({ initial, providers }: { initial: EgressSettings; providers: string[] }) {
  const qc = useQueryClient();
  const [edits, setEdits] = useState<Record<string, EgressEdit>>({});
  const save = useMutation({
    mutationFn: () => api.settings.put("egress", egressWrite(edits)),
    onSuccess: () => {
      setEdits({});
      void qc.invalidateQueries({ queryKey: ["settings", "egress"] });
    },
  });

  const edit = (provider: string, patch: EgressEdit) => {
    setEdits((v) => ({ ...v, [provider]: patch }));
    save.reset();
  };

  const body = egressWrite(edits);
  const invalid = Object.values(edits).some((e) => !e.clear && proxyUrlError(e.value));

  if (providers.length === 0) {
    return <p className="text-[13px] text-fg-3">No providers are configured yet.</p>;
  }

  return (
    <>
      <div className="flex flex-col gap-3">
        {providers.map((p) => {
          const stored = initial[p];
          const e = edits[p];
          const value = e?.value ?? "";
          const clearing = e?.clear ?? false;
          const error = e && !clearing ? proxyUrlError(value) : null;
          const state = clearing
            ? "will be removed"
            : stored?.proxy_url_set
              ? `•••${stored.proxy_url_hint ?? ""}`
              : "none";
          return (
            <div key={p} className="flex flex-col gap-2 sm:flex-row sm:items-end">
              <div className="min-w-0 sm:w-[190px] sm:shrink-0">
                <p className="text-[13px] font-medium">{kindLabel(p)}</p>
                <p className="text-xs text-fg-3 num" title="Stored proxy">
                  {state}
                </p>
              </div>
              <div className="min-w-0 flex-1">
                <TextInput
                  aria-label={`Proxy URL for ${kindLabel(p)}`}
                  value={clearing ? "" : value}
                  onChange={(e2) => edit(p, { value: e2.target.value, clear: false })}
                  placeholder={
                    stored?.proxy_url_set ? "Replace the stored proxy (blank keeps it)" : "https://proxy:8080"
                  }
                  spellCheck={false}
                  autoComplete="off"
                  disabled={clearing}
                  invalid={!!error}
                />
                {error && (
                  <p role="alert" className="mt-1 text-xs text-bad">
                    {error}
                  </p>
                )}
              </div>
              {stored?.proxy_url_set && (
                <Button
                  size="md"
                  variant="ghost"
                  onClick={() =>
                    clearing ? edit(p, { value: "", clear: false }) : edit(p, { value: "", clear: true })
                  }
                >
                  {clearing ? "Undo" : "Remove"}
                </Button>
              )}
            </div>
          );
        })}
      </div>
      <FormFooter
        saved={save.isSuccess}
        error={save.error}
        pending={save.isPending}
        disabled={Object.keys(body).length === 0 || invalid}
        onSave={() => save.mutate()}
      />
    </>
  );
}
