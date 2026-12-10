import { describe, expect, it } from "vitest";
import type { BenchRun, BenchSettings } from "../../lib/api";
import { benchForm, mergeBenchProviders, parseBenchForm, scoreTone } from "./bench";

const SETTINGS: BenchSettings = { nightly_budget: { freepi: 20, gemini: 0 }, hour: "02:00" };

describe("bench budget form", () => {
  it("shows every registry provider, including ones without a stored budget", () => {
    const form = benchForm(SETTINGS, ["freepi", "gemini", "commandcode"]);
    expect(form.hour).toBe("02:00");
    expect(form.budgets).toEqual({ freepi: "20", gemini: "0", commandcode: "20" });
  });

  it("keeps a stored provider that is no longer in the registry", () => {
    expect(benchForm(SETTINGS, ["freepi"]).budgets).toHaveProperty("gemini", "0");
  });

  it("merges providers that arrive after initial mount without clobbering user edits", () => {
    const initial = benchForm({ nightly_budget: {}, hour: "02:00" }, []);
    const edited = { ...initial, budgets: { ...initial.budgets, freepi: "5" } };
    const merged = mergeBenchProviders(edited, SETTINGS, ["freepi", "gemini", "fake-openai"]);
    expect(merged.budgets).toEqual({ freepi: "5", gemini: "0", "fake-openai": "20" });
  });

  it("parses to whole, non-negative numbers and a valid 24-hour time", () => {
    const form = benchForm(SETTINGS, ["freepi", "gemini"]);
    form.budgets.freepi = "35";
    form.hour = "23:45";
    expect(parseBenchForm(form)).toEqual({
      value: { nightly_budget: { freepi: 35, gemini: 0 }, hour: "23:45" },
    });
  });

  it("rejects a bad time, a negative budget and a fraction", () => {
    expect(parseBenchForm({ hour: "24:00", budgets: {} })).toMatchObject({
      error: expect.stringMatching(/time/i),
    });
    expect(parseBenchForm({ hour: "02:00", budgets: { freepi: "-1" } })).toMatchObject({
      error: expect.stringMatching(/freepi/i),
    });
    expect(parseBenchForm({ hour: "02:00", budgets: { freepi: "2.5" } })).toMatchObject({
      error: expect.stringMatching(/whole/i),
    });
  });
});

describe("scoreTone", () => {
  it("is green at 80+, amber in the 60s and red below", () => {
    expect(scoreTone(80)).toBe("ok");
    expect(scoreTone(79)).toBe("warn");
    expect(scoreTone(60)).toBe("warn");
    expect(scoreTone(59)).toBe("bad");
  });

  it("keeps a run without a score neutral", () => {
    const run = { score_total: null } as unknown as BenchRun;
    expect(scoreTone(run.score_total)).toBe("neutral");
  });
});
