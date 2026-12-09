import { createFileRoute } from "@tanstack/react-router";
import { KeysPage } from "../../features/keys/KeysPage";

export const Route = createFileRoute("/_app/keys")({ component: KeysPage });
