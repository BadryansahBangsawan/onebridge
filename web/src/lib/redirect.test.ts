import { QueryClient } from "@tanstack/react-query";
import { describe, expect, it } from "vitest";
import { capabilitiesQuery } from "./queries";
import { safeRedirect, signInSearch } from "./redirect";

describe("safeRedirect", () => {
  it("keeps in-app paths", () => {
    expect(safeRedirect("/settings?tab=keys")).toBe("/settings?tab=keys");
  });
  it("drops anything that could leave the app or loop", () => {
    for (const v of [
      "https://evil.example",
      "//evil.example",
      "/\\evil",
      "settings",
      "/login",
      undefined,
      3,
    ]) {
      expect(safeRedirect(v)).toBe("/");
    }
  });
});

describe("signInSearch", () => {
  it("says the session expired only when this tab was signed in", () => {
    const qc = new QueryClient();
    expect(signInSearch(qc, "/logs")).toEqual({ redirect: "/logs" });
    qc.setQueryData(capabilitiesQuery.queryKey, {
      browser_login: false,
      version: "0.1.28",
      auth: "session",
      api_base: "https://bridge.example/v1",
    });
    expect(signInSearch(qc, "/logs")).toEqual({ redirect: "/logs", reason: "expired" });
  });
});
