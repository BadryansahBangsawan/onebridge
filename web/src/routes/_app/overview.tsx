import { createFileRoute, redirect } from "@tanstack/react-router";

// Every other page lives at /ui/<name>; Overview is the index, so /ui/overview leads there.
export const Route = createFileRoute("/_app/overview")({
  beforeLoad: () => {
    throw redirect({ to: "/", replace: true });
  },
});
