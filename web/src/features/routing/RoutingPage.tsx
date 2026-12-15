import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Plus, Sparkles } from "lucide-react";
import { useEffect, useState } from "react";
import { api } from "../../lib/api";
import { aliasesQuery, autoProfilesQuery, combosQuery, modelsQuery } from "../../lib/queries";
import { useMediaQuery } from "../../lib/useMediaQuery";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { Dialog } from "../../ui/Dialog";
import { AnimatePresence, TabPanel } from "../../ui/motion";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { Segmented } from "../../ui/Segmented";
import { useDiscardGuard } from "../../ui/useDiscardGuard";
import { useRouteDiscardGuard } from "../../ui/useRouteDiscardGuard";
import { useShell } from "../shell/ShellContext";
import { AliasesPanel } from "./AliasesPanel";
import { AutoPanel } from "./AutoPanel";
import { AutoProfileDialog } from "./AutoProfileDialog";
import type { ComboV3 } from "./api";
import { ComboEditorForm, InlineComboEditor } from "./ComboEditor";
import { CombosPanel } from "./CombosPanel";
import { FailoverPolicyPanel } from "./FailoverPolicyPanel";

type DesktopTab = "combos" | "aliases" | "policy";
type MobileTab = "combos" | "auto" | "aliases" | "policy";

export function RoutingPage() {
  const { host } = useShell();
  const hostKey = host?.peerId ?? "";
  const qc = useQueryClient();
  const combos = useQuery(combosQuery);
  const autoProfiles = useQuery(autoProfilesQuery);
  const aliases = useQuery(aliasesQuery);
  const models = useQuery(modelsQuery);

  const [tab, setTab] = useState<DesktopTab>("combos");
  const [mobileTab, setMobileTab] = useState<MobileTab>("combos");
  const [editing, setEditing] = useState<string | "new" | null>(null);
  const [mobileEditorOpen, setMobileEditorOpen] = useState(false);
  const [newAutoOpen, setNewAutoOpen] = useState(false);
  const [deletingCombo, setDeletingCombo] = useState<ComboV3 | null>(null);
  const [comboDirty, setComboDirty] = useState(false);
  const [editorEpoch, setEditorEpoch] = useState(0);
  const comboDiscard = useDiscardGuard(comboDirty);
  const routeDiscard = useRouteDiscardGuard(comboDirty);

  const comboList = (combos.data ?? []) as ComboV3[];
  const autoList = autoProfiles.data ?? [];
  const aliasCount = aliases.data?.length ?? 0;
  const supportsStepOver = comboList.some((c) => c.step_over !== undefined);

  // Reset editor selection on host switch.
  // biome-ignore lint/correctness/useExhaustiveDependencies: hostKey triggers reset
  useEffect(() => {
    setEditing(null);
    setMobileEditorOpen(false);
    setDeletingCombo(null);
    setNewAutoOpen(false);
    setComboDirty(false);
  }, [hostKey]);

  const removeCombo = useMutation({
    mutationFn: (name: string) => api.combos.remove(name),
    onSuccess: (_data, name) => {
      if (editing === name || editing === null) setEditing(null);
      setComboDirty(false);
      setMobileEditorOpen(false);
      void qc.invalidateQueries({ queryKey: ["combos"] });
    },
  });

  const selectedCombo =
    editing === "new"
      ? null
      : editing !== null
        ? (comboList.find((c) => c.name === editing) ?? null)
        : (comboList[0] ?? null);
  // Wide screens edit in the inline column. The modal is only for narrower screens: a modal
  // <dialog> makes the rest of the page inert even when CSS hides it.
  const wide = useMediaQuery("(min-width: 1280px)");
  const modalEditorOpen = !wide && mobileEditorOpen && (editing === "new" || selectedCombo !== null);

  function openNewCombo() {
    comboDiscard.guard(() => {
      setTab("combos");
      setMobileTab("combos");
      setComboDirty(false);
      setEditorEpoch((n) => n + 1);
      setEditing("new");
      setMobileEditorOpen(true);
    });
  }

  function openNewAuto() {
    comboDiscard.guard(() => {
      setComboDirty(false);
      setEditorEpoch((n) => n + 1);
      setTab("combos");
      setMobileTab("auto");
      setNewAutoOpen(true);
    });
  }

  function changeTab(next: DesktopTab) {
    if (next === tab) return;
    comboDiscard.guard(() => {
      setComboDirty(false);
      setTab(next);
    });
  }

  function changeMobileTab(next: MobileTab) {
    if (next === mobileTab) return;
    comboDiscard.guard(() => {
      setComboDirty(false);
      setMobileTab(next);
    });
  }

  function selectCombo(c: ComboV3) {
    if (editing !== "new" && selectedCombo?.name === c.name) {
      setEditing(c.name);
      setMobileEditorOpen(true);
      return;
    }
    comboDiscard.guard(() => {
      setComboDirty(false);
      setEditing(c.name);
      setMobileEditorOpen(true);
    });
  }

  function closeComboModal() {
    comboDiscard.guard(() => {
      setComboDirty(false);
      setMobileEditorOpen(false);
    });
  }

  const desktopTabs = [
    { value: "combos" as const, label: "Combos & Auto", badge: comboList.length + autoList.length },
    { value: "aliases" as const, label: "Aliases & Prefixes", badge: aliasCount },
    { value: "policy" as const, label: "Global Failover Policy" },
  ];

  const mobileTabs = [
    { value: "combos" as const, label: `Combos (${comboList.length})` },
    { value: "auto" as const, label: `Auto (${autoList.length})` },
    { value: "aliases" as const, label: `Aliases (${aliasCount})` },
    { value: "policy" as const, label: "Policy" },
  ];

  const headerActions = (
    <>
      <Button variant="secondary" onClick={openNewAuto} className="hidden sm:inline-flex">
        <Sparkles size={14} />
        New auto profile
      </Button>
      <Button variant="primary" onClick={openNewCombo} className="hidden sm:inline-flex">
        <Plus size={15} />
        New combo
      </Button>
      <Button variant="primary" onClick={openNewCombo} className="h-[38px] px-3.5 text-[13px] sm:hidden">
        <Plus size={15} />
        Combo
      </Button>
    </>
  );

  return (
    <Page>
      <PageHeader title="Routing" actions={headerActions} />

      {/* Desktop tabs + hint */}
      <div className="mb-4 hidden flex-wrap items-center justify-between gap-3 sm:flex">
        <Segmented options={desktopTabs} value={tab} onChange={changeTab} ariaLabel="Routing sections" />
        <p className="text-xs text-fg-3">
          Clients call <span className="font-mono text-fg-2">combo:*</span> or{" "}
          <span className="font-mono text-fg-2">auto/*</span> just like any model ID on{" "}
          <span className="font-mono text-fg-2">/v1</span>
        </p>
      </div>

      {/* Mobile tabs */}
      <div className="mb-4 sm:hidden">
        <Segmented
          options={mobileTabs}
          value={mobileTab}
          onChange={changeMobileTab}
          fullWidth
          ariaLabel="Routing sections"
        />
      </div>

      {/* Desktop view */}
      <div className="hidden sm:block">
        <AnimatePresence mode="wait">
          {tab === "combos" && (
            <TabPanel panelKey="combos">
              <div className="grid grid-cols-1 min-w-0 items-start gap-4 xl:grid-cols-[minmax(0,1fr)_390px]">
                <div className="flex min-w-0 flex-col gap-4">
                  <CombosPanel
                    embedded
                    selectedName={editing === "new" ? null : (selectedCombo?.name ?? null)}
                    onSelect={selectCombo}
                    onRequestNew={openNewCombo}
                    onRequestDelete={(c) => setDeletingCombo(c)}
                  />
                  <AutoPanel embedded onOpenAliases={() => changeTab("aliases")} />
                </div>

                {(editing === "new" || selectedCombo) && (
                  <div className="hidden xl:block">
                    <InlineComboEditor
                      key={`${editing === "new" ? "new" : (selectedCombo?.name ?? "")}-${editorEpoch}`}
                      initial={editing === "new" ? null : selectedCombo}
                      models={models.data ?? []}
                      supportsStepOver={supportsStepOver}
                      existingNames={comboList.map((c) => c.name)}
                      onDirtyChange={setComboDirty}
                      onSaved={(savedName) => {
                        setComboDirty(false);
                        setEditing(savedName);
                      }}
                      onCancel={() =>
                        comboDiscard.guard(() => {
                          setComboDirty(false);
                          setEditorEpoch((n) => n + 1);
                          setEditing(comboList[0]?.name ?? null);
                        })
                      }
                      onDelete={(c) => setDeletingCombo(c)}
                    />
                  </div>
                )}
              </div>
            </TabPanel>
          )}
          {tab === "aliases" && (
            <TabPanel panelKey="aliases">
              <AliasesPanel />
            </TabPanel>
          )}
          {tab === "policy" && (
            <TabPanel panelKey="policy">
              <FailoverPolicyPanel />
            </TabPanel>
          )}
        </AnimatePresence>
      </div>

      {/* Mobile view (matches mobile-routing.png) */}
      <div className="sm:hidden">
        <AnimatePresence mode="wait">
          {mobileTab === "combos" && (
            <TabPanel panelKey="m-combos" className="flex flex-col gap-4">
              <CombosPanel
                embedded
                selectedName={editing === "new" ? null : (selectedCombo?.name ?? null)}
                onSelect={selectCombo}
                onRequestNew={openNewCombo}
                onRequestDelete={(c) => setDeletingCombo(c)}
              />
              <AutoPanel embedded />
            </TabPanel>
          )}
          {mobileTab === "auto" && (
            <TabPanel panelKey="m-auto">
              <AutoPanel embedded />
            </TabPanel>
          )}
          {mobileTab === "aliases" && (
            <TabPanel panelKey="m-aliases">
              <AliasesPanel />
            </TabPanel>
          )}
          {mobileTab === "policy" && (
            <TabPanel panelKey="m-policy">
              <FailoverPolicyPanel />
            </TabPanel>
          )}
        </AnimatePresence>
      </div>

      {/* Mobile / tablet modal for editing or creating a combo (when xl right column is hidden) */}
      <div className="xl:hidden">
        <Dialog
          open={modalEditorOpen}
          onClose={closeComboModal}
          title={editing === "new" ? "New combo" : `Edit combo:${selectedCombo?.name ?? ""}`}
          width={560}
        >
          {modalEditorOpen && (
            <ComboEditorForm
              key={`modal-${editing === "new" ? "new" : selectedCombo?.name}-${editorEpoch}`}
              initial={editing === "new" ? null : selectedCombo}
              models={models.data ?? []}
              supportsStepOver={supportsStepOver}
              existingNames={comboList.map((c) => c.name)}
              showHeader={false}
              onDirtyChange={setComboDirty}
              onSaved={(savedName) => {
                setComboDirty(false);
                setEditing(savedName);
                setMobileEditorOpen(false);
              }}
              onCancel={closeComboModal}
              onDelete={(c) => setDeletingCombo(c)}
            />
          )}
        </Dialog>
      </div>

      {comboDiscard.dialog}
      {routeDiscard}

      <AutoProfileDialog
        open={newAutoOpen}
        profile={null}
        existing={autoList}
        onClose={() => setNewAutoOpen(false)}
      />

      <ConfirmDialog
        open={deletingCombo !== null}
        onClose={() => setDeletingCombo(null)}
        title="Delete combo?"
        body={
          <>
            <span className="font-mono font-semibold num">combo:{deletingCombo?.name}</span> stops resolving
            for callers. This cannot be undone.
          </>
        }
        confirmLabel="Delete combo"
        onConfirm={() => removeCombo.mutateAsync(deletingCombo?.name ?? "")}
      />
    </Page>
  );
}
