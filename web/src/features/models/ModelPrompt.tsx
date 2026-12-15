import { useQuery } from "@tanstack/react-query";
import { useCallback, useState } from "react";
import { systemPromptsQuery } from "../../lib/queries";
import { ErrorState, Skeleton } from "../../ui/States";
import { useDiscardGuard } from "../../ui/useDiscardGuard";
import { PromptForm } from "./PromptForm";
import { promptFor } from "./prompt";

/** The model inspector's Prompt tab: edits the prompt for this model (or its provider default). */
export function ModelPrompt({
  modelId,
  provider,
  providerDisplay,
  onDirtyChange,
}: {
  modelId: string;
  provider?: string;
  providerDisplay?: string;
  onDirtyChange?: (dirty: boolean) => void;
}) {
  const [scope, setScope] = useState<"model" | "provider">("model");
  const [dirty, setDirty] = useState(false);
  const discard = useDiscardGuard(dirty);
  const reportDirty = useCallback(
    (next: boolean) => {
      setDirty(next);
      onDirtyChange?.(next);
    },
    [onDirtyChange],
  );
  const targetKind = scope;
  const targetValue = scope === "model" ? modelId : (provider ?? modelId.split("/")[0] ?? "");

  const prompts = useQuery(systemPromptsQuery({ target_kind: targetKind, target: targetValue }));

  if (prompts.isPending) return <Skeleton className="h-52" />;
  if (prompts.isError) {
    return (
      <div className="rounded-xl border border-line">
        <ErrorState error={prompts.error} onRetry={() => prompts.refetch()} retrying={prompts.isFetching} />
      </div>
    );
  }

  const prompt = promptFor(prompts.data, targetKind, targetValue) ?? null;
  const scopeOptions = provider
    ? ([
        { value: "model", label: "This model" },
        { value: "provider", label: `Provider (${providerDisplay || provider})` },
      ] as const)
    : undefined;

  return (
    <>
      <PromptForm
        key={`${targetKind}:${targetValue}:${prompt?.id ?? "new"}:${prompt?.version ?? 0}`}
        initial={prompt}
        fixedTarget={{ kind: targetKind, target: targetValue }}
        scopeOptions={scopeOptions}
        activeScope={scope}
        onScopeChange={(next) => {
          if (next === scope) return;
          discard.guard(() => {
            reportDirty(false);
            setScope(next);
          });
        }}
        sources={{ models: [], combos: [], providers: [] }}
        onDirtyChange={reportDirty}
      />
      {discard.dialog}
    </>
  );
}
