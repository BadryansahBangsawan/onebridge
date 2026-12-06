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
