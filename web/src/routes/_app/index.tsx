import { createFileRoute } from "@tanstack/react-router";
import { KeyRound, Radio } from "lucide-react";
import { CopyEndpoint } from "../../features/shell/CopyEndpoint";
import { LiveBadge } from "../../features/shell/LiveBadge";
import { useShell } from "../../features/shell/ShellContext";
import { LinkButton } from "../../ui/LinkButton";
import { Page } from "../../ui/Page";
import { PageHeader } from "../../ui/PageHeader";
import { Empty } from "../../ui/States";

export const Route = createFileRoute("/_app/")({ component: Overview });

function Overview() {
  const { caps } = useShell();
  return (
    <Page>
      <PageHeader title="Overview" badge={<LiveBadge />} actions={<CopyEndpoint />} />
      <section className="panel">
        <Empty
          icon={<Radio size={20} />}
          title="No traffic yet"
          action={
            <LinkButton to="/settings">
              <KeyRound size={15} />
              Create an API key
            </LinkButton>
          }
        >
          Point an OpenAI-compatible client at{" "}
          <code className="rounded-md bg-panel-2 px-1.5 py-0.5 text-[12px] text-fg num">{caps.api_base}</code>{" "}
          with a key from Settings. Requests, provider health and alerts show up here.
        </Empty>
      </section>
    </Page>
  );
}
