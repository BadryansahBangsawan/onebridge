import { describe, expect, it } from "vitest";
import { antigravityPasteError, geminiPasteError } from "./paste";

const COOKIE_HEADER = "SAPISID=abc; __Secure-1PSID=def; HSID=ghi; __Secure-1PSIDTS=jkl; OSID=mno";

describe("geminiPasteError", () => {
  it("accepts a Cookie header that carries every core cookie", () => {
    expect(geminiPasteError(COOKIE_HEADER)).toBeNull();
  });

  it("accepts the JSON copy of the same cookies", () => {
    const json = JSON.stringify({
      cookies: [
        { name: "SAPISID", value: "abc" },
        { name: "__Secure-1PSID", value: "def" },
        { name: "HSID", value: "ghi" },
        { name: "__Secure-1PSIDTS", value: "jkl" },
        { name: "OSID", value: "mno" },
      ],
    });
    expect(geminiPasteError(json)).toBeNull();
  });

  it("names the core cookie that is missing instead of accepting a partial bundle", () => {
    const missing = COOKIE_HEADER.replace("; OSID=mno", "");
    expect(geminiPasteError(missing)).toMatch(/OSID/);
  });

  it("rejects empty text and broken JSON", () => {
    expect(geminiPasteError("   ")).toMatch(/paste/i);
    expect(geminiPasteError("{not json")).toMatch(/json/i);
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
