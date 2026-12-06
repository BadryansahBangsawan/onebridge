import { createFileRoute } from "@tanstack/react-router";
import { Users } from "lucide-react";
import { EmptyPage } from "../../ui/EmptyPage";

export const Route = createFileRoute("/_app/accounts")({ component: Screen });

function Screen() {
  return (
    <EmptyPage title="Accounts" icon={<Users size={20} />} heading="No accounts yet">
      Accounts you sign in to or import appear here with their quota and status.
    </EmptyPage>
  );
}
