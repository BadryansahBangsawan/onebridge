import { useMutation, useQueryClient } from "@tanstack/react-query";
import { ArrowDown, ArrowUp, Pause, Play, RefreshCw, RotateCcw, Trash2 } from "lucide-react";
import { type ReactNode, useEffect } from "react";
import { type Account, api } from "../../lib/api";
import { accountTitle, kindLabel } from "../../lib/entities";
import { Button } from "../../ui/Button";
import { Dialog } from "../../ui/Dialog";
import { errorText } from "../../ui/States";

export function AccountActionsDialog({
  account,
  onClose,
  onDelete,
}: {
  account: Account | null;
  onClose: () => void;
  onDelete: (account: Account) => void;
}) {
  const qc = useQueryClient();
  const a = account;
  const refresh = () => {
    void qc.invalidateQueries({ queryKey: ["accounts"] });
    void qc.invalidateQueries({ queryKey: ["providers"] });
    void qc.invalidateQueries({ queryKey: ["models"] });
    void qc.invalidateQueries({ queryKey: ["overview"] });
  };

  const patch = useMutation({
    mutationFn: (body: Parameters<typeof api.accounts.update>[1]) => {
      if (!a) throw new Error("no account");
      return api.accounts.update(a.id, body);
    },
    onSuccess: () => {
      refresh();
      onClose();
    },
  });
  const probe = useMutation({ mutationFn: () => api.accounts.probe(a?.id ?? ""), onSuccess: refresh });
  const reset = useMutation({
    mutationFn: () => api.accounts.resetSession(a?.id ?? ""),
    onSuccess: refresh,
  });

  const accountId = a?.id;
  // biome-ignore lint/correctness/useExhaustiveDependencies: reset mutations only when the target account changes
  useEffect(() => {
    patch.reset();
    probe.reset();
    reset.reset();
  }, [accountId]);

  const pending = patch.isPending || probe.isPending || reset.isPending;
  const paused = a?.status === "paused";
  const quarantined = a?.status === "quarantined";

  const action = (label: string, icon: ReactNode, run: () => void, extra = "") => (
    <Button variant="ghost" className={`justify-start ${extra}`} onClick={run} disabled={pending}>
      {icon}
      {label}
    </Button>
  );

  return (
    <Dialog
      open={a !== null}
      onClose={onClose}
      title={a ? accountTitle(a) : "Account"}
      width={440}
      footer={
        <Button variant="ghost" onClick={onClose}>
          Close
        </Button>
      }
    >
      {a && (
        <div className="flex flex-col gap-1">
          <p className="mb-3 text-[13px] text-fg-2">
            {kindLabel(a.provider)}
            {a.group ? ` · ${a.group}` : ""} · priority <span className="num">{a.priority}</span>
          </p>
          {action(
            probe.isPending ? "Refreshing quota…" : "Refresh quota",
            <RefreshCw size={15} className={probe.isPending ? "animate-spin" : ""} />,
            () => probe.mutate(),
          )}
          {action(
            quarantined ? "Unlock account" : paused ? "Resume" : "Pause",
            quarantined || paused ? <Play size={15} /> : <Pause size={15} />,
            () => patch.mutate({ status: quarantined || paused ? "active" : "paused" }),
          )}
          <div className="flex gap-1">
            {action("Priority up", <ArrowUp size={15} />, () => patch.mutate({ priority: a.priority + 1 }))}
            {action("Priority down", <ArrowDown size={15} />, () =>
              patch.mutate({ priority: Math.max(0, a.priority - 1) }),
            )}
          </div>
          {a.provider === "freepi" && action("Reset session", <RotateCcw size={15} />, () => reset.mutate())}
          <div className="my-1 h-px bg-line" />
          {action(
            "Delete account",
            <Trash2 size={15} />,
            () => {
              onClose();
              onDelete(a);
            },
            "text-bad hover:text-bad",
          )}

          {(patch.isError || probe.isError || reset.isError) && (
            <p role="alert" className="mt-3 rounded-xl bg-bad/10 px-3 py-2 text-[13px] text-bad">
              {errorText(patch.error ?? probe.error ?? reset.error)}
            </p>
          )}
          {probe.isSuccess && (
            <p role="status" className="mt-3 rounded-xl bg-ok/10 px-3 py-2 text-[13px] text-ok">
              Quota and models refreshed.
            </p>
          )}
          {reset.isSuccess && (
            <p role="status" className="mt-3 rounded-xl bg-ok/10 px-3 py-2 text-[13px] text-ok">
              Session reset.
            </p>
          )}
        </div>
      )}
    </Dialog>
  );
}
