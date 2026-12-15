import { createFileRoute } from "@tanstack/react-router";
import { AccountsPage, validateAccountsSearch } from "../../features/accounts/AccountsPage";

export const Route = createFileRoute("/_app/accounts")({
  validateSearch: validateAccountsSearch,
  component: AccountsPage,
});
