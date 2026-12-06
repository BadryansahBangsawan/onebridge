import { createFileRoute } from "@tanstack/react-router";
import { KeysPanel } from "../../features/keys/KeysPanel";
import { EgressSection } from "../../features/settings/EgressSection";
import { R2Section, TelegramSection } from "../../features/settings/NotificationsSection";
import { PeersSection } from "../../features/settings/PeersSection";
import { AgySection, RetentionSection } from "../../features/settings/RetentionSection";
import { SystemSection } from "../../features/settings/SystemSection";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";

export const Route = createFileRoute("/_app/settings")({ component: Settings });

function Settings() {
  return (
    <Page>
      <PageHeader title="Settings" />
      <div className="grid grid-cols-1 items-start gap-4 xl:grid-cols-2">
        <div className="xl:col-span-2">
          <KeysPanel />
        </div>
        <SystemSection />
        <RetentionSection />
        <AgySection />
        <EgressSection />
        <TelegramSection />
        <R2Section />
        <PeersSection />
      </div>
    </Page>
  );
}
