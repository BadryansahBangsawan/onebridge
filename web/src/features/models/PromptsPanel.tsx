import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { FileText, Plus, Trash2 } from "lucide-react";
import { useState } from "react";
import { api, type PromptTargetKind, type SystemPrompt } from "../../lib/api";
import { formatAgo } from "../../lib/format";
import { combosQuery, modelsQuery, providersQuery, systemPromptsQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { Dialog } from "../../ui/Dialog";
import { Pill } from "../../ui/Pill";
import { Empty, ErrorState, Skeleton } from "../../ui/States";
import { Toggle } from "../../ui/Toggle";
import { PromptForm } from "./PromptForm";
import { PROMPT_MODE_LABEL, type PromptSources, promptBody, TARGET_KIND_LABEL } from "./prompt";

const KIND_FILTERS: { value: "" | PromptTargetKind; label: string }[] = [
  { value: "", label: "All targets" },
  { value: "model", label: "Models" },
  { value: "combo", label: "Combos" },
  { value: "auto", label: "Auto profiles" },
  { value: "provider", label: "Providers" },
];

export function PromptsPanel() {
  const prompts = useQuery(systemPromptsQuery());
  const models = useQuery(modelsQuery);
  const combos = useQuery(combosQuery);
  const providers = useQuery(providersQuery);
  const qc = useQueryClient();
  const [kind, setKind] = useState<"" | PromptTargetKind>("");
  const [editor, setEditor] = useState<SystemPrompt | "new" | null>(null);
  const [deleting, setDeleting] = useState<SystemPrompt | null>(null);

  const sources: PromptSources = {
    models: (models.data ?? []).map((m) => m.id),
    combos: (combos.data ?? []).map((c) => c.name),
    providers: [...new Set((providers.data ?? []).map((p) => p.kind))],
  };

  const toggle = useMutation({
    mutationFn: (p: SystemPrompt) =>
      api.systemPrompts.update(p.id, promptBody({ ...p, enabled: !p.enabled })),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["system-prompts"] }),
  });

  const remove = useMutation({
    mutationFn: (id: string) => api.systemPrompts.remove(id),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["system-prompts"] }),
  });

  const listing = prompts.data ?? [];
  const visible = kind ? listing.filter((p) => p.target_kind === kind) : listing;

  return (
    <>
      <div className="mb-4 flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
        <label className="flex items-center gap-2 text-[13px] text-fg-2">
          <span className="sr-only">Filter by target kind</span>
          <select
            value={kind}
            onChange={(e) => setKind(e.target.value as "" | PromptTargetKind)}
            className="h-[38px] rounded-xl border border-line bg-panel px-3 text-[13px] focus:border-lime/50 focus:outline-none"
          >
            {KIND_FILTERS.map((f) => (
              <option key={f.value} value={f.value}>
                {f.label}
              </option>
            ))}
          </select>
          <span className="text-fg-3">
            Model prompts win over combo and provider prompts for each attempt.
          </span>
        </label>
        <Button variant="primary" size="sm" onClick={() => setEditor("new")}>
          <Plus size={14} />
          New prompt
        </Button>
      </div>

      {prompts.isPending && (
        <div className="flex flex-col gap-2" role="status" aria-label="Loading system prompts">
          {[0, 1, 2].map((i) => (
            <Skeleton key={i} className="h-16" />
          ))}
        </div>
      )}

      {prompts.isError && (
        <section className="panel">
          <ErrorState error={prompts.error} onRetry={() => prompts.refetch()} retrying={prompts.isFetching} />
        </section>
      )}

      {prompts.data && listing.length === 0 && (
        <section className="panel">
          <Empty
            icon={<FileText size={20} />}
            title="No system prompts yet"
            action={
              <Button variant="primary" size="sm" onClick={() => setEditor("new")}>
                New prompt
              </Button>
            }
          >
            Add rules per model, combo, auto profile or provider without touching client code.
          </Empty>
        </section>
      )}

      {prompts.data && listing.length > 0 && visible.length === 0 && (
        <section className="panel">
          <Empty
            icon={<FileText size={20} />}
            title="No prompts for this kind"
            action={
              <Button size="sm" onClick={() => setKind("")}>
                Show all targets
              </Button>
            }
          >
            Switch the filter or create a prompt for a{" "}
            {kind ? TARGET_KIND_LABEL[kind].toLowerCase() : "target"}.
          </Empty>
        </section>
      )}

      {visible.length > 0 && (
        <section className="panel overflow-hidden" aria-label="System prompts">
          <div className="hidden grid-cols-[minmax(0,1.4fr)_110px_100px_110px_60px_50px_84px] gap-3 border-b border-line px-5 py-3 text-xs text-fg-3 lg:grid">
            <span>Target</span>
            <span>Kind</span>
            <span>Mode</span>
            <span>Updated</span>
            <span>Version</span>
            <span>On</span>
            <span className="sr-only">Actions</span>
          </div>
          <ul>
            {visible.map((p) => (
              <li key={p.id} className="border-b border-line/70 px-5 py-3 last:border-b-0">
                <div className="flex flex-wrap items-center gap-x-3 gap-y-2 lg:grid lg:grid-cols-[minmax(0,1.4fr)_110px_100px_110px_60px_50px_84px] lg:gap-3">
                  <div className="min-w-0 flex-[1_0_100%] lg:flex-none">
                    <p className="truncate text-[13px] font-semibold num" title={p.target}>
                      {p.target}
                    </p>
                    <p className="truncate text-xs text-fg-3">{p.text.trim().split("\n")[0] ?? ""}</p>
                  </div>
                  <Pill tone="neutral" dot={false}>
                    {TARGET_KIND_LABEL[p.target_kind]}
                  </Pill>
                  <span className="text-xs text-fg-2">{PROMPT_MODE_LABEL[p.mode]}</span>
                  <span className="text-xs text-fg-3">{formatAgo(p.updated_at_ms)}</span>
                  <span className="text-xs text-fg-3 num">v{p.version}</span>
                  <Toggle
                    checked={p.enabled}
                    onChange={() => toggle.mutate(p)}
                    label={`${p.enabled ? "Disable" : "Enable"} the prompt for ${p.target}`}
                    disabled={toggle.isPending}
                  />
                  <div className="ml-auto flex items-center gap-1 lg:ml-0 lg:justify-end">
                    <Button size="sm" onClick={() => setEditor(p)}>
                      Edit
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      aria-label={`Delete the prompt for ${p.target}`}
                      onClick={() => setDeleting(p)}
                    >
                      <Trash2 size={14} />
                    </Button>
                  </div>
                </div>
              </li>
            ))}
          </ul>
        </section>
      )}

      <Dialog
        open={editor !== null}
        onClose={() => setEditor(null)}
        title={editor === "new" || editor === null ? "New system prompt" : `Edit prompt for ${editor.target}`}
        width={680}
      >
        <PromptForm
          key={editor === "new" ? "new" : (editor?.id ?? "closed")}
          initial={editor === "new" || editor === null ? null : editor}
          sources={sources}
          onSaved={() => setEditor(null)}
        />
      </Dialog>

      <ConfirmDialog
        open={deleting !== null}
        onClose={() => setDeleting(null)}
        title="Delete system prompt?"
        body={
          <>
            The prompt for <span className="num">{deleting?.target}</span> stops applying on the next request.
          </>
        }
        confirmLabel="Delete prompt"
        onConfirm={() => remove.mutateAsync(deleting?.id ?? "")}
      />
    </>
  );
}
