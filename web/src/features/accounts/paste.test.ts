import { describe, expect, it } from "vitest";
import { antigravityPasteError, commandcodeKeyError, geminiPasteError, normalizeGeminiPaste } from "./paste";

const COOKIE_HEADER = "SID=sid1; SAPISID=abc; __Secure-1PSID=def; OSID=mno";

describe("geminiPasteError", () => {
  it("accepts a Cookie header with the server's four core cookie groups", () => {
    expect(geminiPasteError(COOKIE_HEADER)).toBeNull();
  });

  it("accepts alternate core cookies (__Secure-3PSID and __Secure-OSID) without HSID or 1PSIDTS", () => {
    expect(geminiPasteError("SID=s1; SAPISID=sap1; __Secure-3PSID=p3; __Secure-OSID=os1")).toBeNull();
  });

  it("rejects a Cookie header that is missing SID", () => {
    const missingSid = "SAPISID=abc; __Secure-1PSID=def; HSID=ghi; __Secure-1PSIDTS=jkl; OSID=mno";
    expect(geminiPasteError(missingSid)).toMatch(/SID/);
  });

  it("accepts gsb credential JSON with a cookies string", () => {
    const json = JSON.stringify({ cookies: COOKIE_HEADER, email: "a@b.test" });
    expect(geminiPasteError(json)).toBeNull();
  });

  it("accepts JSON cookie arrays from browser exporters", () => {
    const wrapped = JSON.stringify({
      cookies: [
        { name: "SID", value: "s1" },
        { name: "SAPISID", value: "abc" },
        { name: "__Secure-1PSID", value: "def" },
        { name: "OSID", value: "mno" },
      ],
    });
    expect(geminiPasteError(wrapped)).toBeNull();

    const bare = JSON.stringify([
      { name: "SID", value: "s1" },
      { name: "SAPISID", value: "abc" },
      { name: "__Secure-3PSID", value: "def" },
      { name: "__Secure-OSID", value: "mno" },
    ]);
    expect(geminiPasteError(bare)).toBeNull();
  });

  it("names the missing core cookie group instead of accepting a partial bundle", () => {
    const missing = "SID=sid1; SAPISID=abc; __Secure-1PSID=def";
    expect(geminiPasteError(missing)).toMatch(/OSID/);
  });

  it("rejects empty text and broken JSON", () => {
    expect(geminiPasteError("   ")).toMatch(/paste/i);
    expect(geminiPasteError("{not json")).toMatch(/json/i);
  });
});

describe("normalizeGeminiPaste", () => {
  it("converts a JSON cookie array into a Cookie header the server accepts", () => {
    const wrapped = JSON.stringify({
      cookies: [
        { name: "SID", value: "s1" },
        { name: "SAPISID", value: "abc" },
        { name: "__Secure-1PSID", value: "def" },
        { name: "OSID", value: "mno" },
      ],
    });
    expect(normalizeGeminiPaste(wrapped)).toBe("SID=s1; SAPISID=abc; __Secure-1PSID=def; OSID=mno");
  });

  it("converts a bare JSON cookie array into a Cookie header", () => {
    const bare = JSON.stringify([
      { name: "SID", value: "s1" },
      { name: "SAPISID", value: "abc" },
    ]);
    expect(normalizeGeminiPaste(bare)).toBe("SID=s1; SAPISID=abc");
  });

  it("preserves gsb JSON objects with a string cookies field and raw Cookie headers", () => {
    const gsb = JSON.stringify({ cookies: COOKIE_HEADER, email: "a@b.test" });
    expect(normalizeGeminiPaste(gsb)).toBe(gsb);
    expect(normalizeGeminiPaste(`  ${COOKIE_HEADER}  `)).toBe(COOKIE_HEADER);
  });
});

describe("antigravityPasteError", () => {
  it("accepts refresh-token JSON", () => {
    expect(antigravityPasteError('{"refresh_token":"1//abc","email":"a@b.c"}')).toBeNull();
  });

  it("accepts the camelCase and nested shapes Google also returns", () => {
    expect(antigravityPasteError('{"refreshToken":"1//abc"}')).toBeNull();
    expect(antigravityPasteError('{"tokens":{"refresh_token":"1//abc"}}')).toBeNull();
  });

  it("rejects JSON without a refresh token and text that is not JSON", () => {
    expect(antigravityPasteError('{"email":"a@b.c"}')).toMatch(/refresh token/i);
    expect(antigravityPasteError("1//abc")).toMatch(/json/i);
    expect(antigravityPasteError("")).toMatch(/paste/i);
  });
});

describe("commandcodeKeyError", () => {
  it("accepts bare user_ keys and auth.json objects carrying a user_ key", () => {
    expect(commandcodeKeyError("user_abc123")).toBeNull();
    expect(commandcodeKeyError('{"api_key":"user_abc123"}')).toBeNull();
    expect(commandcodeKeyError('{"apiKey":"user_abc123"}')).toBeNull();
  });

  it("rejects empty values and keys that do not start with user_", () => {
    expect(commandcodeKeyError("  ")).toMatch(/API key/i);
    expect(commandcodeKeyError("sk-12345")).toMatch(/user_/);
    expect(commandcodeKeyError("user_")).toMatch(/user_/);
    expect(commandcodeKeyError('{"api_key":"sk-123"}')).toMatch(/user_/);
  });
});
