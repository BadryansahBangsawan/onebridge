import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, ShieldCheck } from "lucide-react";
import { type FormEvent, useEffect, useState } from "react";
import { ApiError } from "../../lib/api";
import { Button } from "../../ui/Button";
import { Field, TextInput } from "../../ui/Fields";
import { ErrorState, errorText, Skeleton } from "../../ui/States";
import { POLICY_FAILOVER_OPTIONS, type PolicyFailoverClass, routingApi, routingPolicyQuery } from "./api";

export function FailoverPolicyPanel() {
  const qc = useQueryClient();
  const policy = useQuery(routingPolicyQuery);
  const [maxAttempts, setMaxAttempts] = useState(4);
  const [failoverOn, setFailoverOn] = useState<PolicyFailoverClass[]>([]);
  const [savedNotice, setSavedNotice] = useState(false);

  useEffect(() => {
    if (!policy.data) return;
    setMaxAttempts(policy.data.max_attempts);
    setFailoverOn(policy.data.failover_on);
  }, [policy.data]);

  const save = useMutation({
    mutationFn: () =>
      routingApi.putPolicy({
        max_attempts: Math.max(1, Math.min(10, Math.trunc(maxAttempts))),
        failover_on: failoverOn,
      }),
    onSuccess: (updated) => {
      qc.setQueryData(routingPolicyQuery.queryKey, updated);
      setSavedNotice(true);
    },
  });

  if (policy.isPending) {
    return (
      <div className="panel p-6" role="status" aria-label="Loading failover policy">
        <Skeleton className="h-56" />
      </div>
    );
  }

  if (policy.isError) {
    if (policy.error instanceof ApiError && policy.error.status === 404) {
      return (
        <section className="panel flex flex-col gap-4 p-6">
          <div className="flex items-start gap-3 rounded-xl border border-ok/25 bg-ok/[0.07] px-4 py-3 text-[13px] text-fg-2">
            <ShieldCheck size={18} className="mt-0.5 shrink-0 text-ok" />
            <div>
              <p className="font-semibold text-fg">Failover only before first token</p>
              <p className="mt-0.5 text-xs text-fg-3">
                Global failover policy tuning isn&apos;t exposed on this host version yet. Default account
                failover rules remain active.
              </p>
            </div>
          </div>
        </section>
      );
    }
    return (
      <section className="panel">
        <ErrorState error={policy.error} onRetry={() => policy.refetch()} retrying={policy.isFetching} />
      </section>
    );
  }

  const data = policy.data;
  if (!data) return null;

  const dirty =
    maxAttempts !== data.max_attempts ||
    failoverOn.length !== data.failover_on.length ||
    failoverOn.some((x) => !data.failover_on.includes(x));

  function toggleClass(cls: PolicyFailoverClass) {
    setSavedNotice(false);
    setFailoverOn((cur) => (cur.includes(cls) ? cur.filter((x) => x !== cls) : [...cur, cls]));
  }

  function submit(e: FormEvent) {
    e.preventDefault();
    setSavedNotice(false);
    save.mutate();
  }

  return (
    <form onSubmit={submit} className="panel flex max-w-2xl flex-col gap-5 p-6">
      <div>
        <h2 className="text-base font-semibold text-fg">Global Failover Policy</h2>
        <p className="mt-1 text-xs text-fg-3">
          Controls when OneBridge tries another account for the same model. Changes apply to the next request
          without restart.
        </p>
      </div>

      <div className="flex items-start gap-3 rounded-xl border border-ok/25 bg-ok/[0.07] px-4 py-3 text-[13px]">
        <ShieldCheck size={18} className="mt-0.5 shrink-0 text-ok" />
        <div>
          <p className="font-semibold text-ok">Failover only before first token (enforced)</p>
          <p className="mt-0.5 text-xs text-fg-2">
            Once upstream emits the first token, OneBridge never retries or switches accounts mid-stream.
          </p>
        </div>
      </div>

      <Field
        label="Max attempts per request"
        hint="Number of accounts to try before returning the error (1–10)."
      >
        {(ids) => (
          <div className="flex items-center gap-4">
            <input
              type="range"
              aria-label="Max attempts slider"
              min={1}
              max={10}
              step={1}
              value={maxAttempts}
              onChange={(e) => {
                setSavedNotice(false);
                setMaxAttempts(Number(e.target.value));
              }}
              className="h-1.5 flex-1 cursor-pointer accent-[var(--color-lime)]"
            />
            <TextInput
              {...ids}
              type="number"
              min={1}
              max={10}
              step={1}
              value={maxAttempts}
              onChange={(e) => {
                setSavedNotice(false);
                const v = Number(e.target.value);
                setMaxAttempts(Number.isFinite(v) ? Math.max(1, Math.min(10, Math.trunc(v))) : 1);
              }}
              className="w-20 text-center font-semibold num"
            />
          </div>
        )}
      </Field>

      <fieldset className="m-0 flex flex-col gap-2.5 border-0 p-0">
        <legend className="text-[13px] font-medium text-fg-2">Fail over to another account on</legend>
        <div className="flex flex-wrap gap-2">
          {POLICY_FAILOVER_OPTIONS.map((opt) => {
            const active = failoverOn.includes(opt.id);
            return (
              <button
                key={opt.id}
                type="button"
                aria-pressed={active}
                onClick={() => toggleClass(opt.id)}
                className={`inline-flex h-9 items-center gap-1.5 rounded-xl border px-3 text-xs font-medium transition-colors ${
                  active
                    ? "border-lime/40 bg-olive-tint text-fg"
                    : "border-line-2 bg-panel-2 text-fg-3 hover:border-line-3 hover:text-fg-2"
                }`}
              >
                <Check size={13} className={active ? "text-lime" : "opacity-30"} />
                {opt.label}
              </button>
            );
          })}
        </div>
      </fieldset>

      {save.isError && (
        <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-xs text-bad">
          {errorText(save.error)}
        </p>
      )}

      {savedNotice && (
        <p role="status" className="rounded-xl border border-ok/25 bg-ok/10 px-3 py-2 text-xs text-ok">
          Failover policy saved and active for the next request.
        </p>
      )}

      <div className="flex justify-end gap-2 border-t border-line pt-4">
        <Button variant="primary" type="submit" disabled={!dirty || save.isPending} busy={save.isPending}>
          <Check size={14} />
          {save.isPending ? "Saving…" : "Save policy"}
        </Button>
      </div>
    </form>
  );
}
