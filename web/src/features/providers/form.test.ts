import { describe, expect, it } from "vitest";
import { EMPTY_PROVIDER_FORM, parseHeaderLines, toNewProvider, validateProviderForm } from "./form";

const base = {
  ...EMPTY_PROVIDER_FORM,
  id: "nexa",
  base_url: "https://api.nexa.ai/v1",
  secret: "sk-test",
};

describe("validateProviderForm", () => {
  it("accepts a minimal bearer instance", () => {
    expect(validateProviderForm(base)).toEqual({});
  });

  it("names the field that is wrong", () => {
    const err = validateProviderForm({ ...EMPTY_PROVIDER_FORM });
    expect(err.id).toMatch(/id/i);
    expect(err.base_url).toMatch(/URL/i);
  });

  it("lets the key stay empty so each account brings its own", () => {
    expect(validateProviderForm({ ...base, secret: "" })).toEqual({});
    expect(validateProviderForm({ ...base, auth: "header", auth_header: "X-Api-Key", secret: "" })).toEqual(
      {},
    );
    expect(toNewProvider({ ...base, secret: "   " }).secret).toBeUndefined();
  });

  it("rejects ids that cannot be a URL path segment", () => {
    expect(validateProviderForm({ ...base, id: "My Provider" }).id).toBeTruthy();
    expect(validateProviderForm({ ...base, id: "a/b" }).id).toBeTruthy();
  });

  it("rejects non-http URLs and credentials inside the URL", () => {
    expect(validateProviderForm({ ...base, base_url: "ftp://x" }).base_url).toBeTruthy();
    expect(validateProviderForm({ ...base, base_url: "https://u:p@x/v1" }).base_url).toMatch(/credentials/i);
  });

  it("needs a header name for header auth and no secret for auth none", () => {
    expect(validateProviderForm({ ...base, auth: "header" }).auth_header).toBeTruthy();
    expect(validateProviderForm({ ...base, auth: "none", secret: "" })).toEqual({});
  });

  it("needs models when the source is static", () => {
    expect(validateProviderForm({ ...base, model_source: "static" }).models).toBeTruthy();
    expect(validateProviderForm({ ...base, model_source: "static", models: "a\nb" }).models).toBeUndefined();
  });
});

describe("parseHeaderLines", () => {
  it("splits Name: value lines and reports garbage", () => {
    expect(parseHeaderLines("X-Org: acme\n\nX-Key:a:b")).toEqual({
      headers: { "X-Org": "acme", "X-Key": "a:b" },
      errors: [],
    });
    expect(parseHeaderLines("nope").errors).toHaveLength(1);
  });
});

describe("toNewProvider", () => {
  it("trims, drops the trailing slash and omits empty optional fields", () => {
    expect(
      toNewProvider({ ...base, display: " Nexa ", headers: "X-Org: acme", model_source: "fetch" }),
    ).toEqual({
      id: "nexa",
      display: "Nexa",
      base_url: "https://api.nexa.ai/v1",
      auth: "bearer",
      auth_header: undefined,
      secret: "sk-test",
      headers: { "X-Org": "acme" },
      model_source: "fetch",
      models: undefined,
      unknown_models: "passthrough",
    });
  });

  it("includes strict unknown_models and optional proxy/gates when provided", () => {
    expect(
      toNewProvider({
        ...base,
        unknown_models: "strict",
        proxy_url: "socks5://127.0.0.1:1080",
        rpm: "60",
        concurrency: "4",
      }),
    ).toMatchObject({
      unknown_models: "strict",
      proxy_url: "socks5://127.0.0.1:1080",
      gates: { rpm: 60, concurrency: 4 },
    });
  });

  it("dedupes static model ids across lines and commas", () => {
    expect(toNewProvider({ ...base, model_source: "static", models: "a, b\na\n" }).models).toEqual([
      "a",
      "b",
    ]);
  });
});
