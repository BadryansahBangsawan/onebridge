import { createFileRoute } from "@tanstack/react-router";
import { Boxes } from "lucide-react";
import { EmptyPage } from "../../ui/EmptyPage";

export const Route = createFileRoute("/_app/models")({ component: Screen });

function Screen() {
  return (
    <EmptyPage title="Models" icon={<Boxes size={20} />} heading="No models yet">
      The catalog fills in from the providers enabled on this host.
    </EmptyPage>
  );
}
