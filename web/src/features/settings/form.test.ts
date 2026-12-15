import { describe, expect, it } from "vitest";
import type { R2Settings, RetentionSettings } from "../../lib/api";
import {
  DEFAULT_R2_SETTINGS,
  formatBytes,
  formatUptime,
  intError,
  normalizeR2,
  normalizeTelegram,
  peerUrlError,
  proxyUrlError,
  r2Body,
  r2Errors,
  retentionErrors,
  routeFormErrors,
  secretWrite,
  telegramBody,
  telegramErrors,
  transportText,
  tunnelErrors,
} from "./form";

const retention: RetentionSettings = { request_days: 14, events_days: 14, backup_keep: 7 };

describe("secretWrite", () => {
  it("omits a blank field so the stored secret survives", () => {
    expect(secretWrite("")).toBeUndefined();
    expect(secretWrite("   ")).toBeUndefined();
  });

  it("trims a typed secret", () => {
    expect(secretWrite(" sk-live ")).toBe("sk-live");
  });
});

describe("intError", () => {
  it("holds a value to whole numbers in range", () => {
    expect(intError(5, 1, 10)).toBeNull();
    expect(intError(0, 1, 10)).not.toBeNull();
    expect(intError(11, 1, 10)).not.toBeNull();
    expect(intError(2.5, 0, 10)).not.toBeNull();
  });
});

describe("retentionErrors", () => {
  it("accepts the contract defaults and names each bad field", () => {
    expect(retentionErrors(retention)).toEqual({});
    expect(retentionErrors({ ...retention, request_days: 0, events_days: 366, backup_keep: 61 })).toEqual({
      request_days: "Between 1 and 365.",
      events_days: "Between 1 and 365.",
      backup_keep: "Between 1 and 60.",
    });
  });
});

describe("egress", () => {
  it("validates a proxy URL but lets an empty field mean no proxy", () => {
    expect(proxyUrlError("")).toBeNull();
    expect(proxyUrlError("socks5h://127.0.0.1:1080")).toBeNull();
    expect(proxyUrlError("not a url")).not.toBeNull();
    expect(proxyUrlError("ftp://x")).not.toBeNull();
    expect(proxyUrlError("http://")).not.toBeNull();
  });
});

describe("telegram", () => {
  const settings = normalizeTelegram({
    enabled: true,
    chat_id: " 42 ",
    bot_token_set: true,
    bot_token_hint: "abcd",
  });

  it("defaults quota_low_percent to 10 and events to all true when absent, and validates 1–50", () => {
    expect(settings.quota_low_percent).toBe(10);
    expect(settings.events).toEqual({
      quota_low: true,
      provider_down: true,
      pool_eta: true,
      new_models: true,
      backup_failed: true,
    });
    expect(telegramErrors(settings)).toEqual({});
    expect(telegramErrors({ ...settings, quota_low_percent: 1 })).toEqual({});
    expect(telegramErrors({ ...settings, quota_low_percent: 50 })).toEqual({});
    expect(telegramErrors({ ...settings, quota_low_percent: 0 })).toEqual({
      quota_low_percent: "Between 1 and 50.",
    });
    expect(telegramErrors({ ...settings, quota_low_percent: 51 })).toEqual({
      quota_low_percent: "Between 1 and 50.",
    });
  });

  it("requires a chat id and, until one is stored, a bot token", () => {
    const fresh = normalizeTelegram(null);
    expect(telegramErrors(fresh)).toEqual({
      chat_id: "Paste the chat id the bot should post to.",
      bot_token: "Paste the bot token from @BotFather.",
    });
    expect(telegramErrors({ ...fresh, chat_id: " 42 " })).toEqual({
      bot_token: "Paste the bot token from @BotFather.",
    });
    expect(telegramErrors({ ...fresh, bot_token_set: true })).toEqual({
      chat_id: "Paste the chat id the bot should post to.",
    });
  });

  it("accepts a saved setup with a stored token and a chat id", () => {
    expect(telegramErrors(normalizeTelegram({ chat_id: "-100123", bot_token_set: true }))).toEqual({});
  });

  it("leaves the token out when the field is blank and includes quota_low_percent and events", () => {
    expect(telegramBody(settings, "")).toEqual({
      enabled: true,
      chat_id: "42",
      quota_low_percent: 10,
      events: {
        quota_low: true,
        provider_down: true,
        pool_eta: true,
        new_models: true,
        backup_failed: true,
      },
    });
  });

  it("sends a typed token and custom quota_low_percent", () => {
    expect(telegramBody({ ...settings, quota_low_percent: 25 }, "123:abc")).toEqual({
      enabled: true,
      chat_id: "42",
      quota_low_percent: 25,
      events: {
        quota_low: true,
        provider_down: true,
        pool_eta: true,
        new_models: true,
        backup_failed: true,
      },
      bot_token: "123:abc",
    });
  });
});

describe("r2", () => {
  const r2: R2Settings = {
    enabled: true,
    account_id: "acc",
    bucket: "onebridge",
    access_key_id: "AKIA",
    secret_set: true,
    prefix: "backups/",
    keep_days: 7,
  };

  it("requires account and bucket only while backups are on", () => {
    expect(r2Errors(r2)).toEqual({});
    expect(r2Errors({ ...r2, bucket: " ", account_id: "" })).toEqual({
      bucket: "A bucket is required when backups are on.",
      account_id: "An account id is required when backups are on.",
    });
    expect(r2Errors({ ...r2, enabled: false, bucket: "", account_id: "" })).toEqual({});
  });

  it("omits a blank secret and trims identifiers", () => {
    expect(r2Body({ ...r2, account_id: " acc " }, "")).toMatchObject({
      account_id: "acc",
      bucket: "onebridge",
      keep_days: 7,
    });
    expect(r2Body(r2, "")).not.toHaveProperty("secret_access_key");
    expect(r2Body(r2, "sec")).toMatchObject({ secret_access_key: "sec" });
  });

  it("normalizes a partial unconfigured server payload ({secret_set: false}) with the full R2 default shape", () => {
    const normalized = normalizeR2({ secret_set: false });
    expect(normalized).toEqual(DEFAULT_R2_SETTINGS);
    expect(normalized).toEqual({
      enabled: false,
      account_id: "",
      bucket: "",
      access_key_id: "",
      secret_set: false,
      secret_hint: undefined,
      prefix: "onebridge/",
      keep_days: 30,
    });
    expect(r2Errors(normalized)).toEqual({});
    expect(r2Body(normalized, "")).toEqual({
      enabled: false,
      account_id: "",
      bucket: "",
      access_key_id: "",
      prefix: "onebridge/",
      keep_days: 30,
    });
  });

  it("preserves an explicitly empty prefix when returned by the server", () => {
    expect(normalizeR2({ ...DEFAULT_R2_SETTINGS, prefix: "" }).prefix).toBe("");
  });
});

describe("transportText", () => {
  it("names connection refused only when the text says so", () => {
    expect(
      transportText("error sending request for url (http://127.0.0.1:9/health): connection refused"),
    ).toBe("Could not connect: connection refused.");
  });

  it("does not borrow a cause from a bare reqwest send failure", () => {
    expect(transportText("error sending request for url (http://127.0.0.1:9/health)")).toBe(
      "Could not connect.",
    );
    expect(transportText("upstream connect failed: error sending request")).toBe("Could not connect.");
  });

  it("reads a host named like a cause as just the url it is", () => {
    expect(transportText("error sending request for url (http://timeout.example/health)")).toBe(
      "Could not connect.",
    );
    expect(transportText("error sending request for url (http://tls.example/health)")).toBe(
      "Could not connect.",
    );
  });

  it("names the cause the text actually gives", () => {
    expect(transportText("operation timed out")).toBe("No answer in time.");
    expect(transportText("dns error: failed to lookup address information")).toBe(
      "Could not find that host.",
    );
    expect(transportText("invalid peer certificate: UnknownIssuer")).toBe(
      "The connection is not trusted.",
    );
  });

  it("keeps an error it does not recognise, and says so when there is none", () => {
    expect(transportText("peer answered 401 Unauthorized")).toBe("peer answered 401 Unauthorized");
    expect(transportText("")).toBe("Could not connect.");
    expect(transportText(undefined)).toBe("Could not connect.");
  });
});

describe("peerUrlError", () => {
  it("requires https off loopback", () => {
    expect(peerUrlError("https://bbserver.badry.engineer")).toBeNull();
    expect(peerUrlError("http://bbserver.badry.engineer")).toBe("Plain http:// is only allowed on loopback.");
  });

  it("allows plain http on loopback", () => {
    expect(peerUrlError("http://127.0.0.1:20140")).toBeNull();
    expect(peerUrlError("http://localhost:20140")).toBeNull();
    expect(peerUrlError("http://[::1]:20140")).toBeNull();
  });

  it("refuses link-local targets", () => {
    expect(peerUrlError("https://169.254.169.254")).toBe("Link-local addresses are not allowed.");
    expect(peerUrlError("http://[fe80::1]:20140")).toBe("Link-local addresses are not allowed.");
  });

  it("rejects junk and empty input", () => {
    expect(peerUrlError("")).toBe("Enter the peer's dashboard URL.");
    expect(peerUrlError("bbserver")).toBe("Not a valid URL.");
    expect(peerUrlError("ftp://bbserver")).toBe("Use an https:// URL.");
  });
});

describe("system formatting", () => {
  it("prints bytes with a unit", () => {
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(42 * 1024 * 1024)).toBe("42 MB");
    expect(formatBytes(-1)).toBe("—");
  });

  it("prints uptime in the two largest units", () => {
    expect(formatUptime(40)).toBe("40s");
    expect(formatUptime(12 * 60 + 5)).toBe("12m");
    expect(formatUptime(2 * 3600 + 15 * 60)).toBe("2h 15m");
    expect(formatUptime(3 * 86_400 + 4 * 3600 + 30)).toBe("3d 4h");
  });
});

describe("routeFormErrors and tunnelErrors", () => {
  it("requires a name and valid proxy URL when adding a route", () => {
    expect(routeFormErrors({ name: "", proxy_url: "", requireUrl: true })).toEqual({
      name: "Give the route a name.",
      proxy_url: "Enter a proxy URL.",
    });
    expect(routeFormErrors({ name: "SG", proxy_url: "socks5h://127.0.0.1:1080", requireUrl: true })).toEqual(
      {},
    );
    expect(routeFormErrors({ name: "SG", proxy_url: "", requireUrl: false })).toEqual({});
  });

  it("validates ssh_host when tunnel is enabled and port range", () => {
    expect(tunnelErrors({ enabled: true, ssh_host: "", remote_port: "20181", local_port: "" })).toEqual({
      ssh_host: "Enter the SSH host.",
    });
    expect(
      tunnelErrors({ enabled: true, ssh_host: "bbserver", remote_port: "70000", local_port: "" }),
    ).toEqual({
      remote_port: "Between 1 and 65535.",
    });
    expect(tunnelErrors({ enabled: false, ssh_host: "", remote_port: "", local_port: "" })).toEqual({});
  });
});
