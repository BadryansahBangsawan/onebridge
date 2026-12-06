// Local first-pass checks for the paste fallbacks. The server still verifies the credential;
// these only stop an obviously incomplete paste before it costs a round trip.

const CORE_COOKIES = ["SAPISID", "__Secure-1PSID", "HSID", "__Secure-1PSIDTS", "OSID"];

/** The cookie name must appear as a name or JSON key, not as part of a longer cookie. */
function hasCookie(text: string, name: string): boolean {
  const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return new RegExp(`(?:^|[;\\s,"'{])${escaped}(?:=|"|'|\\s|;|,|$)`).test(text);
}

export function geminiPasteError(text: string): string | null {
  const trimmed = text.trim();
  if (!trimmed) return "Paste the cookies from the Chrome window.";
  if (trimmed.startsWith("{") || trimmed.startsWith("[")) {
    try {
      JSON.parse(trimmed);
    } catch {
      return "That doesn't parse as JSON. Paste the Cookie header or the F12 cookie table.";
    }
  }
  const missing = CORE_COOKIES.filter((name) => !hasCookie(trimmed, name));
  if (missing.length > 0) {
    return `The cookies are incomplete: ${missing.join(", ")} ${missing.length === 1 ? "is" : "are"} missing. Sign in on the Mac and copy them again.`;
  }
  return null;
}

/** Recursively finds a refresh token under the shapes Google's token responses use. */
function findRefreshToken(value: unknown, depth: number): string | null {
  if (depth > 4 || value === null || typeof value !== "object") return null;
  for (const [key, v] of Object.entries(value)) {
    if ((key === "refresh_token" || key === "refreshToken") && typeof v === "string" && v) return v;
  }
  for (const v of Object.values(value)) {
    const found = findRefreshToken(v, depth + 1);
    if (found) return found;
  }
  return null;
}

export function antigravityPasteError(text: string): string | null {
  const trimmed = text.trim();
  if (!trimmed) return "Paste the refresh-token JSON from the sign-in step.";
  let parsed: unknown;
  try {
    parsed = JSON.parse(trimmed);
  } catch {
    return "That isn't JSON. Paste the refresh-token JSON exactly as the sign-in step produced it.";
  }
  if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
    return "This JSON has no refresh token. Paste the object with a refresh_token field.";
  }
  if (!findRefreshToken(parsed, 0)) {
    return "This JSON has no refresh token. Paste the object with a refresh_token field.";
  }
  return null;
}
