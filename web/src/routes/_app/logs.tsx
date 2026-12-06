import { createFileRoute } from "@tanstack/react-router";
import { ScrollText } from "lucide-react";
import { EmptyPage } from "../../ui/EmptyPage";

export const Route = createFileRoute("/_app/logs")({ component: Screen });

function Screen() {
  return (
    <EmptyPage title="Logs" icon={<ScrollText size={20} />} heading="No requests yet">
      Every request through OneBridge lands here with its model, account, status and timing.
    </EmptyPage>
  );
}
