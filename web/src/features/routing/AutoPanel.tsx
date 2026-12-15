import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowRight, BrainCircuit, Pencil, Plus, Trash2 } from "lucide-react";
import { useState } from "react";
import { type AutoProfile, api } from "../../lib/api";
import { formatContext, formatMs, kindLabel } from "../../lib/entities";
import { formatPercent } from "../../lib/observe";
import { aliasesQuery, autoProfilesQuery, usageQuery } from "../../lib/queries";
import { useProviderProfiles } from "../../lib/useProviderProfile";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { HoverCard } from "../../ui/motion";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { Empty, ErrorState, Skeleton } from "../../ui/States";
import { AutoProfileDialog } from "./AutoProfileDialog";
import { candidatePercent, weightShares } from "./auto";

export function AutoPanel({
  embedded = false,
  onOpenAliases,
}: {
  embedded?: boolean;
  onOpenAliases?: () => void;
} = {}) {
  const profiles = useQuery(autoProfilesQuery);
  const aliases = useQuery({ ...aliasesQuery, enabled: embedded });
  const usage = useQuery(usageQuery(7));
  const profileFor = useProviderProfiles();
  const qc = useQueryClient();
  const [editor, setEditor] = useState<AutoProfile | "new" | null>(null);
  const [deleting, setDeleting] = useState<AutoProfile | null>(null);

  const remove = useMutation({
    mutationFn: (name: string) => api.autoProfiles.remove(name),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["auto-profiles"] }),
  });

  const all = profiles.data ?? [];
  const editing = editor === "new" ? null : editor;
  const usageByModel = new Map((usage.data?.by_model ?? []).map((u) => [u.model, u]));
  const prefixAliases = (aliases.data ?? []).filter((a) => a.kind === "prefix").slice(0, 4);
  const totalAliases = aliases.data?.length ?? 0;

  const content = (
    <>
      {!embedded && (
        <div className="mb-4 flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
          <p className="max-w-[62ch] text-[13px] leading-relaxed text-fg-2">
            An auto profile turns <span className="num text-fg-2">auto/name</span> into the three best models
            that meet its requirements. Scores come from 24-hour success and TTFT plus bench results.
          </p>
          <Button variant="primary" size="sm" onClick={() => setEditor("new")}>
            <Plus size={14} />
            New profile
          </Button>
        </div>
      )}

      {profiles.isPending && (
        <div
          className="grid grid-cols-1 gap-3 sm:grid-cols-2"
          role="status"
          aria-label="Loading auto profiles"
        >
          {[0, 1, 2, 3].map((i) => (
            <Skeleton key={i} className="h-[116px]" />
          ))}
        </div>
      )}

      {profiles.isError && (
        <ErrorState
          error={profiles.error}
          onRetry={() => profiles.refetch()}
          retrying={profiles.isFetching}
        />
      )}

      {profiles.data && all.length === 0 && (
        <Empty
          icon={<BrainCircuit size={20} />}
          title="No auto profiles"
          action={
            <Button variant="primary" size="sm" onClick={() => setEditor("new")}>
              New profile
            </Button>
          }
        >
          Create one to route <span className="num">auto/fast</span> to whichever models are doing best right
          now.
        </Empty>
      )}

      {all.length > 0 && (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          {all.map((p) => {
            const top = p.candidates[0];
            const topProv = top?.model.split("/")[0] ?? "gemini";
            const topModelName = top
              ? top.model.includes("/")
                ? top.model.slice(top.model.indexOf("/") + 1)
                : top.model
              : null;
            const topScore = top ? Math.round(candidatePercent(top.score, p.weights)) : null;
            const topUsage = top ? usageByModel.get(top.model) : undefined;
            const shares = weightShares(p.weights);
            const caps = requiredCaps(p);

            return (
              <HoverCard key={p.name}>
                <article className="flex h-full flex-col justify-between gap-2.5 rounded-xl border border-line bg-panel-2 p-3.5 transition-colors hover:border-line-2">
                  <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="truncate font-mono text-[14px] font-semibold text-fg num">
                          {p.name}
                        </span>
                        {caps.map((cap) => (
                          <span
                            key={cap}
                            className="rounded-md border border-line-2 bg-panel px-1.5 py-0.5 text-[10.5px] font-medium text-fg-2"
                          >
                            {cap}
                          </span>
                        ))}
                      </div>
                      <p className="mt-0.5 truncate text-[11px] text-fg-3 num">
                        {p.required.min_context > 0
                          ? `${formatContext(p.required.min_context)} context`
                          : "any context"}
                        {` · ${shares.success}% / ${shares.ttft}% / ${shares.bench}%`}
                      </p>
                    </div>
                    <div className="flex shrink-0 items-center gap-1">
                      <Button
                        size="sm"
                        variant="ghost"
                        onClick={() => setEditor(p)}
                        aria-label={`Edit ${p.name}`}
                        className="h-7 px-2 text-xs"
                      >
                        <Pencil size={12} />
                        <span className="sr-only sm:not-sr-only">Edit</span>
                      </Button>
                      {!p.seed && (
                        <Button
                          size="sm"
                          variant="ghost"
                          onClick={() => setDeleting(p)}
                          aria-label={`Delete ${p.name}`}
                          className="h-7 px-1.5 text-fg-3 hover:text-bad"
                        >
                          <Trash2 size={13} />
                        </Button>
                      )}
                    </div>
                  </div>

                  {top && topModelName ? (
                    <button
                      type="button"
                      onClick={() => setEditor(p)}
                      className="flex items-center justify-between gap-2.5 rounded-lg border border-line/80 bg-panel px-2.5 py-2 text-left transition-colors hover:border-line-2"
                    >
                      <div className="flex min-w-0 items-center gap-2.5">
                        <ProviderLogo
                          kind={topProv}
                          name={kindLabel(topProv)}
                          profile={profileFor(topProv)}
                          size={24}
                        />
                        <div className="min-w-0">
                          <p className="truncate text-xs font-semibold text-fg">#1 {topModelName}</p>
                          <p className="truncate text-[11px] text-fg-3 num">
                            {[
                              topUsage?.ttft_p50_ms != null ? formatMs(topUsage.ttft_p50_ms) : null,
                              topUsage ? formatPercent(topUsage.success_rate) : null,
                              `${p.candidates.length} ${p.candidates.length === 1 ? "candidate" : "candidates"}`,
                            ]
                              .filter(Boolean)
                              .join(" · ")}
                          </p>
                        </div>
                      </div>
                      {topScore !== null && (
                        <span className="shrink-0 rounded-md border border-lime/30 bg-olive-tint px-2 py-1 text-xs font-bold text-lime num">
                          {topScore}
                        </span>
                      )}
                    </button>
                  ) : (
                    <p className="rounded-lg border border-dashed border-line-2 px-2.5 py-2 text-[11.5px] text-fg-3">
                      No scored candidates yet. Bench runs and 24-hour stats fill this in.
                    </p>
                  )}
                </article>
              </HoverCard>
            );
          })}
        </div>
      )}

      {embedded && onOpenAliases && (
        <div className="mt-4 flex flex-wrap items-center justify-between gap-2.5 border-t border-line pt-3.5 text-xs">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="text-fg-3">Compat aliases:</span>
            {prefixAliases.length > 0 ? (
              prefixAliases.map((a) => (
                <span
                  key={a.id}
                  className="rounded-md border border-line-2 bg-panel-2 px-2 py-0.5 font-mono text-[11px] text-fg-2 num"
                >
                  {a.from}* → {a.to}*
                </span>
              ))
            ) : (
              <span className="text-fg-3">None configured</span>
            )}
          </div>
          <button
            type="button"
            onClick={onOpenAliases}
            className="inline-flex items-center gap-1 font-semibold text-lime transition-colors hover:text-lime-hover"
          >
            All {totalAliases} aliases
            <ArrowRight size={13} />
          </button>
        </div>
      )}

      <AutoProfileDialog
        open={editor !== null}
        profile={editing}
        existing={all}
        onClose={() => setEditor(null)}
      />
      <ConfirmDialog
        open={deleting !== null}
        onClose={() => setDeleting(null)}
        title="Delete auto profile"
        confirmLabel="Delete profile"
        body={
          <>
            Delete <span className="font-semibold text-fg num">{deleting?.name}</span>? Requests to it start
            failing once it is gone.
          </>
        }
        onConfirm={() => (deleting ? remove.mutateAsync(deleting.name) : Promise.resolve())}
      />
    </>
  );

  if (embedded) {
    return (
      <section className="panel flex min-w-0 flex-col p-[18px] sm:p-5" aria-labelledby="auto-profiles-title">
        <div className="mb-3.5 flex flex-wrap items-baseline justify-between gap-2">
          <div className="flex flex-wrap items-baseline gap-2">
            <h2 id="auto-profiles-title" className="text-[15px] font-semibold text-fg">
              Smart auto profiles
            </h2>
            <span className="hidden text-xs text-fg-3 sm:inline">
              Ranked every 60s from live success, TTFT &amp; bench
            </span>
          </div>
          <div className="flex items-center gap-2">
            <span className="text-xs font-medium text-fg-3">
              <span className="hidden sm:inline">Top 3 form fallback</span>
              <span className="font-semibold text-lime sm:hidden">{all.length} active</span>
            </span>
            <Button
              variant="primary"
              size="sm"
              onClick={() => setEditor("new")}
              className="h-8 px-2.5 text-xs sm:hidden"
            >
              <Plus size={13} />
              New profile
            </Button>
          </div>
        </div>
        {content}
      </section>
    );
  }

  return content;
}

function requiredCaps(p: AutoProfile): string[] {
  const out: string[] = [];
  if (p.required.tools) out.push("tools");
  if (p.required.vision) out.push("vision");
  if (p.required.reasoning) out.push("think");
  return out;
}
