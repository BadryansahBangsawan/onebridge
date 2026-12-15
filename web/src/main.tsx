import { MutationCache, QueryCache, QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createRouter, RouterProvider } from "@tanstack/react-router";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { ApiError, isUnauthorized } from "./lib/api";
import { signInSearch } from "./lib/redirect";
import { routeTree } from "./routeTree.gen";
import { MotionProvider } from "./ui/motion";
import "./styles.css";

function onAuthLost(err: unknown) {
  if (!isUnauthorized(err)) return;
  const { pathname, href } = router.state.location;
  if (pathname === "/login") return;
  const search = signInSearch(queryClient, href);
  queryClient.clear();
  void router.navigate({ to: "/login", search });
}

const queryClient = new QueryClient({
  queryCache: new QueryCache({ onError: onAuthLost }),
  mutationCache: new MutationCache({ onError: onAuthLost }),
  defaultOptions: {
    queries: {
      staleTime: 10_000,
      retry: (count, err) => !(err instanceof ApiError && err.status >= 400 && err.status < 500) && count < 2,
    },
  },
});

const router = createRouter({
  routeTree,
  basepath: "/ui",
  context: { queryClient },
  defaultPreload: "intent",
  defaultPreloadStaleTime: 0,
  scrollRestoration: true,
});

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router;
  }
}

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <QueryClientProvider client={queryClient}>
        <MotionProvider>
          <RouterProvider router={router} />
        </MotionProvider>
      </QueryClientProvider>
    </StrictMode>,
  );
}
