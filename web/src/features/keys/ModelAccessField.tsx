import { useQuery } from "@tanstack/react-query";
import { Ban, Plus, X } from "lucide-react";
import { type KeyboardEvent, useId, useMemo, useState } from "react";
import { autoProfilesQuery, combosQuery, modelsQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";

// docs/specs/key-model-access.md: the server enforces these limits too (400 otherwise).
const MAX_ENTRIES = 200;
const MAX_CHARS = 200;

/** `!x` and `-x` block a model; any other entry allows it. */
export const isDenyEntry = (entry: string) => entry.startsWith("!") || entry.startsWith("-");

/** "All models", "1 model", "N models": how a key's list reads in the keys list. */
export function accessLabel(entries: string[] | undefined): string {
  const n = entries?.length ?? 0;
  if (n === 0) return "All models";
  return n === 1 ? "1 model" : `${n} models`;
}

function entryProblem(entries: string[], entry: string): string | null {
  const lower = entry.toLowerCase();
  if (entries.some((e) => e.toLowerCase() === lower)) return "Already in the list.";
  if (entries.length >= MAX_ENTRIES) return `A key can list at most ${MAX_ENTRIES} entries.`;
  return null;
}

export interface ModelAccess {
  entries: string[];
  draft: string;
  error: string | null;
  setDraft: (value: string) => void;
  remove: (entry: string) => void;
  /** Adds what is typed in the box; returns the full list, or null when that entry is refused. */
  flush: () => string[] | null;
  reset: (entries: string[]) => void;
}

export function useModelAccess(initial: string[] = []): ModelAccess {
  const [entries, setEntries] = useState(initial);
  const [draft, setDraftValue] = useState("");
  const [error, setError] = useState<string | null>(null);

  function flush(): string[] | null {
    const entry = draft.trim();
    if (!entry) return entries;
    const problem = entryProblem(entries, entry);
    if (problem) {
      setError(problem);
      return null;
    }
    const next = [...entries, entry];
    setEntries(next);
    setDraftValue("");
    setError(null);
    return next;
  }

  return {
    entries,
    draft,
    error,
    setDraft: (value) => {
      setDraftValue(value);
      setError(null);
    },
    remove: (entry) => setEntries((list) => list.filter((e) => e !== entry)),
    flush,
    reset: (list) => {
      setEntries(list);
      setDraftValue("");
      setError(null);
    },
  };
}

/**
 * The allowlist editor: chips for each entry and one box that searches the catalog (models,
 * combos, auto profiles) or takes a pattern. `active` loads the catalog only while it is shown;
 * `hideLegend` keeps the legend for screen readers where the dialog title already says it.
 */
export function ModelAccessField({
  access,
  active,
  hideLegend = false,
}: {
  access: ModelAccess;
  active: boolean;
  hideLegend?: boolean;
}) {
  const ids = { list: useId(), hint: useId(), error: useId() };
  const models = useQuery({ ...modelsQuery, enabled: active });
  const combos = useQuery({ ...combosQuery, enabled: active });
  const autos = useQuery({ ...autoProfilesQuery, enabled: active });
  const { entries } = access;

  const options = useMemo(() => {
    const taken = new Set(entries.map((e) => e.toLowerCase()));
    const all = [
      ...(models.data ?? []).filter((m) => !m.removed).map((m) => m.id),
      ...(combos.data ?? []).map((c) => `combo:${c.name}`),
      ...(autos.data ?? []).map((p) => p.name),
    ];
    return [...new Set(all)].filter((id) => !taken.has(id.toLowerCase())).sort();
  }, [entries, models.data, combos.data, autos.data]);

  const summary =
    entries.length === 0
      ? "Every model is allowed."
      : entries.some((e) => !isDenyEntry(e))
        ? "Only the models below are allowed."
        : "Every model is allowed except the ones below.";

  function onKeyDown(e: KeyboardEvent<HTMLInputElement>) {
    // Enter adds the entry instead of sending the surrounding form.
    if (e.key === "Enter") {
      e.preventDefault();
      access.flush();
    }
  }

  return (
    <fieldset className="flex flex-col gap-2.5">
      <legend className={hideLegend ? "sr-only" : "mb-1 text-[13px] font-medium"}>Model access</legend>
      <p className={hideLegend ? "text-[13px] text-fg-2" : "-mt-1 text-xs text-fg-3"}>{summary}</p>

      {entries.length > 0 && (
        <ul className="flex flex-wrap gap-1.5" aria-label="Model access entries">
          {entries.map((entry) => {
            const deny = isDenyEntry(entry);
            return (
              <li
                key={entry}
                className={`inline-flex h-7 max-w-full items-center gap-1 rounded-[9px] border pr-1 pl-2.5 ${
                  deny ? "border-bad/30 bg-bad/10 text-bad" : "border-line-2 bg-panel-2 text-fg"
                }`}
              >
                {deny && <Ban size={12} aria-hidden className="shrink-0" />}
                <span className="truncate font-mono text-[12px]" title={entry}>
                  {entry}
                </span>
                <button
                  type="button"
                  onClick={() => access.remove(entry)}
                  aria-label={`Remove ${entry}`}
                  className="grid size-5 shrink-0 place-items-center rounded-[6px] text-current opacity-70 transition-opacity hover:opacity-100 focus-visible:opacity-100"
                >
                  <X size={12} />
                </button>
              </li>
            );
          })}
        </ul>
      )}

      <div className="flex gap-2">
        <input
          value={access.draft}
          onChange={(e) => access.setDraft(e.target.value)}
          onKeyDown={onKeyDown}
          list={ids.list}
          aria-label="Add a model or pattern"
          aria-invalid={access.error ? true : undefined}
          aria-describedby={access.error ? ids.error : ids.hint}
          placeholder="Search models or type a pattern"
          autoComplete="off"
          spellCheck={false}
          maxLength={MAX_CHARS}
          className="h-9 min-w-0 flex-1 rounded-[10px] border border-line-2 bg-panel-2 px-3 font-mono text-[13px] placeholder:font-sans placeholder:text-fg-3 focus:border-lime/50 focus:outline-none aria-[invalid=true]:border-bad/60"
        />
        <datalist id={ids.list}>
          {options.map((id) => (
            <option key={id} value={id} />
          ))}
        </datalist>
        <Button
          size="sm"
          variant="secondary"
          onClick={() => access.flush()}
          disabled={!access.draft.trim()}
          className="h-9"
        >
          <Plus size={14} />
          Add
        </Button>
      </div>
      {access.error ? (
        <p id={ids.error} className="text-xs text-bad">
          {access.error}
        </p>
      ) : (
        <p id={ids.hint} className="text-xs text-fg-3">
          <code className="font-mono">gemini/*</code> allows a whole provider,{" "}
          <code className="font-mono">!model</code> blocks one.
        </p>
      )}
    </fieldset>
  );
}
