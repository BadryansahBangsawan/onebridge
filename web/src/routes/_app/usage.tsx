import { createFileRoute } from "@tanstack/react-router";
import { ChartSpline } from "lucide-react";
import { EmptyPage } from "../../ui/EmptyPage";

export const Route = createFileRoute("/_app/usage")({ component: Screen });

function Screen() {
  return (
    <EmptyPage title="Usage" icon={<ChartSpline size={20} />} heading="No usage yet">
      Token totals, latency per model and success rates build up from the request log.
    </EmptyPage>
  );
}
