import { useQuery } from "@tanstack/react-query";
import { systemPromptsQuery } from "../../lib/queries";
import { ErrorState, Skeleton } from "../../ui/States";
import { PromptForm } from "./PromptForm";
import { promptFor } from "./prompt";

/** The model panel's System prompt tab: the prompt for exactly this model, created on first save. */
export function ModelPrompt({ modelId }: { modelId: string }) {
  const prompts = useQuery(systemPromptsQuery({ target_kind: "model", target: modelId }));

  if (prompts.isPending) return <Skeleton className="h-44" />;
  if (prompts.isError) {
    return (
      <div className="rounded-xl border border-line">
        <ErrorState error={prompts.error} onRetry={() => prompts.refetch()} retrying={prompts.isFetching} />
      </div>
    );
  }

  const prompt = promptFor(prompts.data, "model", modelId) ?? null;
  return (
    <PromptForm
      key={`${modelId}:${prompt?.id ?? "new"}`}
      initial={prompt}
      fixedTarget={{ kind: "model", target: modelId }}
      sources={{ models: [], combos: [], providers: [] }}
    />
  );
}
