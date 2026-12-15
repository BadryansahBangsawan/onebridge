import type { QueryClient } from "@tanstack/react-query";
import { capabilitiesQuery } from "./queries";

/** Search params for /login after a 401: "expired" only when this tab was signed in before. */
export function signInSearch(
  queryClient: QueryClient,
  href: string,
): { redirect: string; reason?: "expired" } {
  const wasSignedIn = queryClient.getQueryData(capabilitiesQuery.queryKey) !== undefined;
  return wasSignedIn ? { redirect: href, reason: "expired" } : { redirect: href };
}

/** Only same-app paths survive; anything else (absolute URLs, protocol-relative, junk) goes to "/". */
export function safeRedirect(value: unknown): string {
  if (
    typeof value !== "string" ||
    !value.startsWith("/") ||
    value.startsWith("//") ||
    value.startsWith("/\\")
  )
    return "/";
  if (value === "/login" || value.startsWith("/login?")) return "/";
  return value;
}
