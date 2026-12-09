import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { api, type RetentionSettings } from "../../lib/api";
import { settingQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
import { Segmented } from "../../ui/Segmented";
import { errorText, Skeleton } from "../../ui/States";
import { LoadError, Section } from "./Section";

const REQ_PRESETS = [
  { value: "7", label: "7 d" },
  { value: "14", label: "14 d" },
  { value: "30", label: "30 d" },
] as const;

const EVT_PRESETS = [
  { value: "7", label: "7 d" },
  { value: "14", label: "14 d" },
  { value: "30", label: "30 d" },
  { value: "90", label: "90 d" },
] as const;

export function mergePreset(
  presets: readonly { value: string; label: string }[],
  current: number,
  formatLabel: (v: number) => string,
): { value: string; label: string }[] {
  const s = String(current);
  if (presets.some((p) => p.value === s)) return [...presets];
  return [...presets, { value: s, label: formatLabel(current) }].sort(
    (a, b) => Number(a.value) - Number(b.value),
  );
}

export function RetentionSection() {
  const q = useQuery(settingQuery("retention"));
  return (
    <Section id="retention" title="Keep history for" description="Older rows are removed every night.">
      {q.isPending ? (
        <Skeleton className="h-28" />
      ) : q.isError ? (
        <LoadError error={q.error} onRetry={() => q.refetch()} retrying={q.isFetching} />
      ) : (
        <HistoryRetentionRows initial={q.data} />
      )}
    </Section>
  );
}

function HistoryRetentionRows({ initial }: { initial: RetentionSettings }) {
  const qc = useQueryClient();
  const [selected, setSelected] = useState(initial);
  const [lastAttempt, setLastAttempt] = useState<RetentionSettings | null>(null);
  const [saved, setSaved] = useState(false);

  const save = useMutation({
    mutationFn: (next: RetentionSettings) => api.settings.put("retention", next),
    onMutate: (next) => {
      setSaved(false);
      setLastAttempt(next);
    },
    onSuccess: (res, vars) => {
      const next = (res as RetentionSettings | undefined) ?? vars;
      setSelected(next);
      setSaved(true);
      qc.setQueryData(["settings", "retention"], next);
    },
  });

  function pick(patch: Partial<RetentionSettings>) {
    const next = { ...selected, ...patch };
    setSelected(next);
    save.mutate(next);
  }

  return (
    <div className="-mx-5 -mb-5 divide-y divide-line border-t border-line sm:-mx-[22px] sm:-mb-[22px]">
      <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-3.5 sm:px-[22px]">
        <div className="min-w-0 flex-1">
          <p className="text-[13.5px] font-medium text-fg">Request logs</p>
          <p className="mt-0.5 text-xs text-fg-3">Model, account, timing and tokens of each request.</p>
        </div>
        <Segmented
          size="sm"
          surface="inset"
          ariaLabel="Request logs retention"
          value={String(selected.request_days)}
          onChange={(v) => pick({ request_days: Number(v) })}
          options={mergePreset(REQ_PRESETS, selected.request_days, (v) => `${v} d`)}
        />
      </div>

      <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-3.5 sm:px-[22px]">
        <div className="min-w-0 flex-1">
          <p className="text-[13.5px] font-medium text-fg">Events</p>
          <p className="mt-0.5 text-xs text-fg-3">Logins, cooldowns, providers going up or down.</p>
        </div>
        <Segmented
          size="sm"
          surface="inset"
          ariaLabel="Events retention"
          value={String(selected.events_days)}
          onChange={(v) => pick({ events_days: Number(v) })}
          options={mergePreset(EVT_PRESETS, selected.events_days, (v) => `${v} d`)}
        />
      </div>

      {(save.isPending || saved || save.isError) && (
        <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-2.5 text-xs sm:px-[22px]">
          {save.isPending ? (
            <span role="status" className="text-fg-3">
              Saving…
            </span>
          ) : save.isError ? (
            <>
              <span role="alert" className="text-bad">
                Couldn&apos;t save. {errorText(save.error)}
              </span>
              {lastAttempt && (
                <Button size="sm" onClick={() => save.mutate(lastAttempt)}>
                  Retry
                </Button>
              )}
            </>
          ) : (
            <span role="status" className="text-ok">
              Saved
            </span>
          )}
        </div>
      )}
    </div>
  );
}
