import { createFileRoute } from "@tanstack/react-router";
import { Plug } from "lucide-react";
import { EmptyPage } from "../../ui/EmptyPage";

export const Route = createFileRoute("/_app/providers")({ component: Screen });

function Screen() {
  return (
    <EmptyPage title="Providers" icon={<Plug size={20} />} heading="No providers set up">
      Providers appear here with their health, ready accounts and endpoint once they are enabled on this host.
    </EmptyPage>
  );
}
