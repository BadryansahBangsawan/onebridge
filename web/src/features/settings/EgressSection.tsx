import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { api, type EgressSettings } from "../../lib/api";
import { kindLabel } from "../../lib/entities";
import { providersQuery, settingQuery } from "../../lib/queries";
import { useOnce } from "../../lib/useOnce";
import { Button } from "../../ui/Button";
import { TextInput } from "../../ui/Fields";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { Skeleton } from "../../ui/States";
import { type EgressEdit, egressProviders, egressWrite, proxyUrlError } from "./form";
import { FormFooter, LoadError, Section } from "./Section";

export function EgressSection() {
  const egress = useQuery(settingQuery("egress"));
  const providers = useQuery(providersQuery);
  return (
    <Section
      id="egress"
      title="Per-provider egress"
      description="Route IP-restricted providers through a dedicated proxy or residential tunnel. Leave blank for direct egress. Saved changes apply after OneBridge restarts."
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
  const sendSave = useOnce(() => save.mutateAsync());

  const edit = (provider: string, patch: EgressEdit) => {
    setEdits((v) => ({ ...v, [provider]: patch }));
    save.reset();
  };

  const body = egressWrite(edits);
  const invalid = Object.values(edits).some((e) => !e.clear && proxyUrlError(e.value));

  if (providers.length === 0) {
    return <p className="text-[13px] text-fg-3">No providers are configured yet.</p>;
  }

  function submit(e: FormEvent) {
    e.preventDefault();
    if (Object.keys(body).length === 0 || invalid) return;
    void sendSave();
  }

  return (
    <form onSubmit={submit} noValidate>
      <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
        {providers.map((p) => {
          const stored = initial[p];
          const fromEnv = stored?.source === "env";
          const e = edits[p];
          const value = e?.value ?? "";
          const clearing = e?.clear ?? false;
          const error = e && !clearing ? proxyUrlError(value) : null;
          const hasProxy = !clearing && (Boolean(value.trim()) || Boolean(stored?.proxy_url_set));
          const state = fromEnv
            ? `Set by ONEBRIDGE_EGRESS_${p.toUpperCase()}`
            : clearing
              ? "will be removed"
              : stored?.proxy_url_set
                ? `Proxy •••${stored.proxy_url_hint ?? ""}`
                : "Direct";
          return (
            <div
              key={p}
              className={`flex flex-col gap-2 rounded-[13px] border p-3 transition-colors ${
                hasProxy ? "border-lime/30 bg-olive-tint/60" : "border-line bg-panel-2/60"
              }`}
            >
              <div className="flex items-center gap-2.5">
                <ProviderLogo kind={p} name={kindLabel(p)} size={26} />
                <div className="min-w-0 flex-1">
                  <p className="truncate text-[13px] font-semibold leading-tight text-fg">{kindLabel(p)}</p>
                  <p
                    className={`truncate text-[11.5px] num ${
                      clearing ? "text-warn" : hasProxy ? "font-medium text-lime" : "text-fg-3"
                    }`}
                  >
                    {state}
                  </p>
                </div>
              </div>
              <div className="flex min-w-0 items-center gap-1.5">
                <TextInput
                  aria-label={`Proxy URL for ${kindLabel(p)}`}
                  value={clearing ? "" : value}
                  onChange={(e2) => edit(p, { value: e2.target.value, clear: false })}
                  placeholder={
                    fromEnv
                      ? "Set in the environment"
                      : stored?.proxy_url_set
                        ? "New proxy URL (blank keeps)"
                        : "Direct (or socks5://…)"
                  }
                  spellCheck={false}
                  autoComplete="off"
                  disabled={clearing || fromEnv}
                  invalid={!!error}
                  className="h-8 min-w-0 flex-1 bg-panel text-xs"
                />
                {stored?.proxy_url_set && !fromEnv && (
                  <Button
                    size="sm"
                    variant="ghost"
                    className="h-8 px-2"
                    onClick={() =>
                      clearing ? edit(p, { value: "", clear: false }) : edit(p, { value: "", clear: true })
                    }
                  >
                    {clearing ? "Undo" : "Clear"}
                  </Button>
                )}
              </div>
              {error && (
                <p role="alert" className="text-xs text-bad">
                  {error}
                </p>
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
        submit
      />
    </form>
  );
}
