import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Download } from "lucide-react";
import { useState } from "react";
import { adminExtras, type ImportResult, importSourcesQuery } from "../../lib/adminExtras";
import { kindLabel } from "../../lib/entities";
import { useOnce } from "../../lib/useOnce";
import { useProviderProfiles } from "../../lib/useProviderProfile";
import { Button } from "../../ui/Button";
import { Pill } from "../../ui/Pill";
import { ProviderLogo } from "../../ui/ProviderLogo";
import { Empty, errorText, Skeleton } from "../../ui/States";
import { LoadError, Section } from "./Section";

const SOURCE_META: Record<string, { label: string; kind: string }> = {
  gsb: { label: "gemini-stealth-bridge", kind: "gemini" },
  freepi: { label: "freepi-bridge", kind: "freepi" },
  freecode: { label: "freecode-bridge", kind: "freecode" },
  commandcode: { label: "Command Code", kind: "commandcode" },
  agy: { label: "agy-profiler", kind: "antigravity" },
};

function sourceLabel(id: string): string {
  return SOURCE_META[id]?.label ?? id;
}

function sourceKind(id: string): string {
  return SOURCE_META[id]?.kind ?? id;
}

function accountCountText(count: number): string {
  return `${count} ${count === 1 ? "account" : "accounts"} found`;
}

function importSummary(result: ImportResult): string {
  const added = result.imported.filter((item) => !item.updated).length;
  const updated = result.imported.filter((item) => item.updated).length;
  const skipped = result.skipped.length;
  const parts: string[] = [];
  if (added > 0) parts.push(`${added} imported`);
  if (updated > 0) parts.push(`${updated} updated`);
  if (skipped > 0) parts.push(`${skipped} skipped`);
  return parts.length > 0 ? parts.join(" · ") : "No accounts imported.";
}

export function ImportSection() {
  const qc = useQueryClient();
  const sourcesQuery = useQuery(importSourcesQuery);
  const [activeTarget, setActiveTarget] = useState<string | "all" | null>(null);
  const [result, setResult] = useState<ImportResult | null>(null);

  const runImport = useMutation({
    mutationFn: (sources?: string[]) => adminExtras.importBridges.run(sources),
    onSuccess: (res) => {
      setResult(res);
      void qc.invalidateQueries({ queryKey: ["accounts"] });
      void qc.invalidateQueries({ queryKey: ["providers"] });
      void qc.invalidateQueries({ queryKey: ["models"] });
      void qc.invalidateQueries({ queryKey: ["overview"] });
      void qc.invalidateQueries({ queryKey: ["import-sources"] });
    },
    onSettled: () => setActiveTarget(null),
  });

  const sendImport = useOnce((sources?: string[]) => runImport.mutateAsync(sources));

  function startImport(target: string | "all") {
    setActiveTarget(target);
    runImport.reset();
    void sendImport(target === "all" ? undefined : [target]);
  }

  const sources = sourcesQuery.data?.sources ?? [];
  const foundSources = sources.filter((s) => s.found);
  const missingCount = sources.length - foundSources.length;
  const profileFor = useProviderProfiles();

  return (
    <Section
      id="import"
      title="Import from old bridges"
      description="Copies accounts in. The old files are never changed."
      headerAction={
        foundSources.length > 0 ? (
          <Button
            size="sm"
            variant="secondary"
            onClick={() => startImport("all")}
            disabled={runImport.isPending}
            busy={runImport.isPending && activeTarget === "all"}
          >
            <Download size={13} />
            {runImport.isPending && activeTarget === "all" ? "Importing…" : "Import all"}
          </Button>
        ) : undefined
      }
    >
      {sourcesQuery.isPending && <Skeleton className="h-32" />}
      {sourcesQuery.isError && (
        <LoadError
          error={sourcesQuery.error}
          onRetry={() => sourcesQuery.refetch()}
          retrying={sourcesQuery.isFetching}
        />
      )}

      {sourcesQuery.data && sources.length === 0 && (
        <Empty icon={<Download size={18} />} title="No import sources">
          This host did not report any legacy bridge paths to scan.
        </Empty>
      )}

      {sourcesQuery.data && sources.length > 0 && (
        <div className="-mx-5 -mb-5 divide-y divide-line border-t border-line sm:-mx-[22px] sm:-mb-[22px]">
          {foundSources.length === 0 ? (
            <p className="px-5 py-3.5 text-xs text-fg-3 sm:px-[22px]">
              No old bridge folders found on this host.
            </p>
          ) : (
            <ul className="divide-y divide-line" aria-label="Import sources">
              {foundSources.map((src) => {
                const label = sourceLabel(src.id);
                const kind = sourceKind(src.id);
                const busyThis = runImport.isPending && activeTarget === src.id;
                return (
                  <li
                    key={src.id}
                    className="flex items-center justify-between gap-3 px-5 py-3.5 sm:px-[22px]"
                  >
                    <div className="flex min-w-0 flex-1 items-center gap-3">
                      <ProviderLogo kind={kind} name={label} profile={profileFor(kind)} size={28} />
                      <div className="min-w-0 flex-1">
                        <p className="truncate text-[13.5px] font-medium text-fg">{label}</p>
                        <p className="mt-0.5 truncate text-xs text-fg-3 num" title={src.path}>
                          {accountCountText(src.accounts)}
                        </p>
                      </div>
                    </div>
                    <Button
                      size="sm"
                      variant="secondary"
                      aria-label={`Import from ${label}`}
                      onClick={() => startImport(src.id)}
                      disabled={runImport.isPending}
                      busy={busyThis}
                    >
                      {busyThis ? "Importing…" : "Import"}
                    </Button>
                  </li>
                );
              })}
            </ul>
          )}

          {missingCount > 0 && foundSources.length > 0 && (
            <p className="px-5 py-3 text-xs text-fg-4 sm:px-[22px]">
              {missingCount} {missingCount === 1 ? "other source was" : "other sources were"} not found on
              this host.
            </p>
          )}

          {runImport.isError && (
            <div className="px-5 py-3 sm:px-[22px]">
              <p role="alert" className="rounded-xl bg-bad/10 px-3 py-2 text-xs text-bad">
                {errorText(runImport.error)}
              </p>
            </div>
          )}

          {result && (
            <div className="flex flex-col gap-2 px-5 py-3.5 sm:px-[22px]">
              <p role="status" className="text-xs font-medium text-fg-2">
                {importSummary(result)}
              </p>
              {(result.imported.length > 0 || result.skipped.length > 0) && (
                <ul className="flex flex-col gap-1.5" aria-label="Import results">
                  {result.imported.map((item) => (
                    <li
                      key={`${item.provider}:${item.name}`}
                      className="flex items-center justify-between gap-2 rounded-[10px] bg-panel-2 px-2.5 py-2 text-xs"
                    >
                      <span className="flex min-w-0 items-center gap-2">
                        <ProviderLogo
                          kind={item.provider}
                          name={kindLabel(item.provider)}
                          profile={profileFor(item.provider)}
                          size={20}
                        />
                        <span className="truncate font-medium text-fg">{item.name}</span>
                        <span className="shrink-0 text-fg-3">{kindLabel(item.provider)}</span>
                      </span>
                      <Pill tone={item.updated ? "neutral" : "ok"}>
                        {item.updated ? "Updated" : "Imported"}
                      </Pill>
                    </li>
                  ))}
                  {result.skipped.map((item) => (
                    <li
                      key={`skip:${item.source}:${item.reason}`}
                      className="flex items-center justify-between gap-2 rounded-[10px] bg-panel-2 px-2.5 py-2 text-xs"
                    >
                      <div className="min-w-0">
                        <p className="truncate font-medium text-fg-2">{sourceLabel(item.source)}</p>
                        <p className="truncate text-[11px] text-fg-3" title={item.reason}>
                          {item.reason}
                        </p>
                      </div>
                      <Pill tone="warn">Skipped</Pill>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          )}
        </div>
      )}
    </Section>
  );
}
