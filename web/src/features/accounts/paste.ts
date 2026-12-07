// Local first-pass checks for pasted credentials. The server still verifies every credential;
// these only catch an obviously incomplete paste before it costs a round trip.

// Mirrors ob-gemini's CORE_ANY_OF (crates/providers/gemini/src/cookies.rs): one cookie from each group.
const GEMINI_CORE_GROUPS: readonly (readonly string[])[] = [
  ["SID"],
  ["__Secure-1PSID", "__Secure-3PSID"],
  ["SAPISID"],
  ["OSID", "__Secure-OSID"],
];

const COMMANDCODE_KEY_FIELDS = ["api_key", "apiKey", "COMMAND_CODE_API_KEY", "COMMANDCODE_API_KEY"] as const;

/** The cookie name must appear as a name or JSON key, not as part of a longer cookie. */
function hasCookie(text: string, name: string): boolean {
  const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return new RegExp(`(?:^|[;\\s,"'{])${escaped}(?:=|"|'|\\s|;|,|$)`).test(text);
}

interface CookieRecord {
  name?: unknown;
  value?: unknown;
}

function serializeCookieArray(entries: unknown[]): string | null {
  const pairs: string[] = [];
  for (const item of entries) {
    if (item === null || typeof item !== "object") continue;
    const { name, value } = item as CookieRecord;
    if (typeof name === "string" && name.trim() && typeof value === "string" && value.trim()) {
      pairs.push(`${name.trim()}=${value.trim()}`);
    }
  }
  return pairs.length > 0 ? pairs.join("; ") : null;
}

/**
 * Turns browser cookie-exporter JSON arrays (`[{name, value}]` or `{cookies: [{name, value}]}`)
 * into a Cookie header string that ob-gemini parses; leaves raw Cookie headers and gsb JSON untouched.
 */
export function normalizeGeminiPaste(text: string): string {
  const trimmed = text.trim();
  if (!trimmed.startsWith("{") && !trimmed.startsWith("[")) return trimmed;
  try {
    const parsed: unknown = JSON.parse(trimmed);
    if (Array.isArray(parsed)) {
      return serializeCookieArray(parsed) ?? trimmed;
    }
    if (parsed !== null && typeof parsed === "object") {
      const cookies = (parsed as { cookies?: unknown }).cookies;
      if (Array.isArray(cookies)) {
        return serializeCookieArray(cookies) ?? trimmed;
      }
    }
  } catch {
    // Handled by geminiPasteError.
  }
  return trimmed;
}

export function geminiPasteError(text: string): string | null {
  const trimmed = text.trim();
  if (!trimmed) return "Paste the cookies from gemini.google.com/app.";
  let checkText = trimmed;
  if (trimmed.startsWith("{") || trimmed.startsWith("[")) {
    let parsed: unknown;
    try {
      parsed = JSON.parse(trimmed);
    } catch {
      return "That doesn't parse as JSON. Paste the Cookie header or the F12 cookie export.";
    }
    if (Array.isArray(parsed)) {
      checkText = serializeCookieArray(parsed) ?? "";
    } else if (parsed !== null && typeof parsed === "object") {
      const cookies = (parsed as { cookies?: unknown }).cookies;
      if (typeof cookies === "string") {
        checkText = cookies;
      } else if (Array.isArray(cookies)) {
        checkText = serializeCookieArray(cookies) ?? "";
      }
    }
  }
  const missing = GEMINI_CORE_GROUPS.filter((group) => !group.some((name) => hasCookie(checkText, name))).map(
    (group) => group.join(" or "),
  );
  if (missing.length > 0) {
    return `The cookies are incomplete: ${missing.join(", ")} ${missing.length === 1 ? "is" : "are"} missing. Copy the Cookie header from gemini.google.com/app and try again.`;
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

export function commandcodeKeyError(text: string): string | null {
  const trimmed = text.trim();
  if (!trimmed) return "Paste the API key.";
  let key = trimmed;
  if (trimmed.startsWith("{")) {
    let parsed: unknown;
    try {
      parsed = JSON.parse(trimmed);
    } catch {
      return "That isn't valid JSON. Paste a Command Code key starting with user_ or your auth.json.";
    }
    if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
      return "Command Code keys start with user_. Paste one from commandcode.ai.";
    }
    const obj = parsed as Record<string, unknown>;
    const found = COMMANDCODE_KEY_FIELDS.map((field) => obj[field]).find(
      (value): value is string => typeof value === "string" && value.trim().length > 0,
    );
    key = found?.trim() ?? "";
  }
  if (!key.startsWith("user_") || key.length <= "user_".length) {
    return "Command Code API keys start with user_. Paste one from commandcode.ai.";
  }
  return null;
}
