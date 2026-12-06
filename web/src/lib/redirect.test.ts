import { describe, expect, it } from "vitest";
import { safeRedirect } from "./redirect";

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
