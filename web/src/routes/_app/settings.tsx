import { useQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { Info, Play, Plus, Stethoscope } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { RunBenchDialog } from "../../features/models/RunBenchDialog";
import { BenchSettingsSection } from "../../features/settings/BenchSettingsSection";
import {
  AssignmentsSection,
  RoutesSection,
  TunnelSection,
} from "../../features/settings/EgressRoutesSection";
import { ImportSection } from "../../features/settings/ImportSection";
import { R2Section, TelegramSection } from "../../features/settings/NotificationsSection";
import { PeersSection } from "../../features/settings/PeersSection";
import { RetentionSection } from "../../features/settings/RetentionSection";
import { SystemSection, useDoctorCheck } from "../../features/settings/SystemSection";
import { modelsQuery, providersQuery } from "../../lib/queries";
import { Button } from "../../ui/Button";
import { easeOutExpo, motion, Reveal } from "../../ui/motion";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { Segmented } from "../../ui/Segmented";

export const Route = createFileRoute("/_app/settings")({ component: SettingsPage });

type SettingsTab = "network" | "backups" | "notifications" | "benchmark" | "system";

const SETTINGS_TABS = [
  { value: "network", label: "Network" },
  { value: "backups", label: "Backups & data" },
  { value: "notifications", label: "Notifications" },
  { value: "benchmark", label: "Benchmark" },
  { value: "system", label: "System" },
] as const;

function tabFromHash(hash: string): SettingsTab | null {
  const clean = hash.replace(/^#/, "").toLowerCase();
  if (clean === "network" || clean === "peers" || clean === "routes" || clean === "tunnel") return "network";
  if (clean === "backups" || clean === "retention" || clean === "r2") return "backups";
  if (clean === "notifications" || clean === "alerts" || clean === "telegram") return "notifications";
  if (clean === "benchmark" || clean === "bench") return "benchmark";
  if (clean === "system" || clean === "import") return "system";
  return null;
}

export function SettingsPage() {
  const [tab, setTabState] = useState<SettingsTab>(() => tabFromHash(window.location.hash) ?? "network");
  const [addingRoute, setAddingRoute] = useState(false);
  const [benchRunOpen, setBenchRunOpen] = useState(false);
  const [queued, setQueued] = useState<number | null>(null);
  const doctor = useDoctorCheck();
  const models = useQuery({ ...modelsQuery, enabled: tab === "benchmark" });
  const providers = useQuery({ ...providersQuery, enabled: tab === "benchmark" });

  /** Keep the open section in the hash, so reload and Back land on it. */
  const setTab = useCallback((next: SettingsTab) => {
    setTabState(next);
    const url = `${window.location.pathname}${window.location.search}#${next}`;
    if (`${window.location.pathname}${window.location.search}${window.location.hash}` !== url) {
      window.history.pushState(null, "", url);
    }
  }, []);

  useEffect(() => {
    const onHash = () => setTabState(tabFromHash(window.location.hash) ?? "network");
    window.addEventListener("hashchange", onHash);
    window.addEventListener("popstate", onHash);
    return () => {
      window.removeEventListener("hashchange", onHash);
      window.removeEventListener("popstate", onHash);
    };
  }, []);

  const headerActions =
    tab === "network" ? (
      <Button variant="primary" onClick={() => setAddingRoute(true)}>
        <Plus size={15} />
        Add route
      </Button>
    ) : tab === "benchmark" ? (
      <Button variant="secondary" onClick={() => setBenchRunOpen(true)}>
        <Play size={15} />
        Run now
      </Button>
    ) : tab === "system" ? (
      <Button
        variant="secondary"
        onClick={() => doctor.runDoctor.mutate()}
        disabled={doctor.runDoctor.isPending}
        busy={doctor.runDoctor.isPending}
      >
        <Stethoscope size={15} className={doctor.runDoctor.isPending ? "animate-pulse" : ""} />
        {doctor.runDoctor.isPending ? "Running…" : "Run doctor"}
      </Button>
    ) : undefined;

  return (
    <Page>
      <PageHeader title="Settings" actions={headerActions} />

      <Reveal className="mb-4">
        <Segmented
          ariaLabel="Settings sections"
          value={tab}
          onChange={setTab}
          options={SETTINGS_TABS}
          className="w-full"
        />
      </Reveal>

      <motion.div
        key={tab}
        initial={{ opacity: 0, y: 8 }}
        animate={{ opacity: 1, y: 0 }}
        transition={{ duration: 0.22, ease: easeOutExpo }}
      >
        {tab === "network" && (
          <div className="flex flex-col gap-4">
            <RoutesSection
              adding={addingRoute}
              onOpenAdd={() => setAddingRoute(true)}
              onCloseAdd={() => setAddingRoute(false)}
            />
            <div className="grid grid-cols-1 items-start gap-4 xl:grid-cols-[minmax(0,1fr)_440px]">
              <AssignmentsSection />
              <div className="flex min-w-0 flex-col gap-4">
                <PeersSection />
                <TunnelSection />
              </div>
            </div>
          </div>
        )}

        {tab === "backups" && (
          <div className="flex flex-col gap-3">
            <div className="grid grid-cols-1 items-start gap-4 xl:grid-cols-2">
              <RetentionSection />
              <R2Section />
            </div>
            <p className="flex items-center gap-2 px-0.5 text-xs text-fg-3">
              <Info size={14} className="shrink-0 text-fg-4" aria-hidden />
              Every choice here saves as soon as you pick it.
            </p>
          </div>
        )}

        {tab === "notifications" && <TelegramSection />}

        {tab === "benchmark" && (
          <div className="flex flex-col gap-4">
            {queued !== null && (
              <p role="status" className="rounded-xl bg-ok/10 px-3.5 py-2.5 text-[13px] text-ok">
                Queued {queued} {queued === 1 ? "benchmark run" : "benchmark runs"}. Results appear on Models.
              </p>
            )}
            <BenchSettingsSection onRunNow={() => setBenchRunOpen(true)} />
            <RunBenchDialog
              open={benchRunOpen}
              onClose={() => setBenchRunOpen(false)}
              models={models.data ?? []}
              providers={providers.data ?? []}
              onQueued={(n) => setQueued(n)}
            />
          </div>
        )}

        {tab === "system" && (
          <div className="grid grid-cols-1 items-start gap-4 xl:grid-cols-[minmax(0,1fr)_520px]">
            <SystemSection
              liveChecks={doctor.liveChecks}
              doctorPending={doctor.runDoctor.isPending}
              doctorError={doctor.runDoctor.error}
              onDoctorRun={() => doctor.runDoctor.mutate()}
            />
            <ImportSection />
          </div>
        )}
      </motion.div>
    </Page>
  );
}
