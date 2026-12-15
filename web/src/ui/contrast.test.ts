import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

const css = readFileSync(resolve(process.cwd(), "src/styles.css"), "utf8");
const tokens = new Map(
  [...css.matchAll(/--color-([a-z0-9-]+):\s*(#[0-9a-fA-F]{6});/g)].map((match) => [match[1], match[2]]),
);

function token(name: string): string {
  const value = tokens.get(name);
  if (!value) throw new Error(`missing --color-${name}`);
  return value;
}

function channels(hex: string): [number, number, number] {
  return [1, 3, 5].map((i) => Number.parseInt(hex.slice(i, i + 2), 16)) as [number, number, number];
}

function luminance(hex: string): number {
  const linear = (channel: number) => {
    const c = channel / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  const [r, g, b] = channels(hex);
  return 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
}

function contrast(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return ((hi ?? 0) + 0.05) / ((lo ?? 0) + 0.05);
}

function blend(top: string, bottom: string, alpha: number): string {
  const t = channels(top);
  const b = channels(bottom);
  const mixed = t.map((v, i) => Math.round(v * alpha + (b[i] ?? 0) * (1 - alpha)));
  return `#${mixed.map((v) => v.toString(16).padStart(2, "0")).join("")}`;
}

const SURFACES = ["bg", "well", "panel", "panel-2", "raise", "elevated", "line", "line-2"];

describe("text contrast", () => {
  it("keeps fg-3 at 4.5:1 on every surface it is used on", () => {
    const fg3 = token("fg-3");
    for (const surface of SURFACES) {
      const ratio = contrast(fg3, token(surface));
      expect(ratio, `fg-3 on --color-${surface}`).toBeGreaterThanOrEqual(4.5);
    }
    const row = blend(token("panel-2"), token("panel"), 0.5);
    expect(contrast(fg3, row), "fg-3 on bg-panel-2/50 over panel").toBeGreaterThanOrEqual(4.5);
  });

  it("keeps fg-3 visibly dimmer than fg-2", () => {
    expect(luminance(token("fg-3"))).toBeLessThan(luminance(token("fg-2")));
    expect(contrast(token("fg-2"), token("fg-3"))).toBeGreaterThanOrEqual(1.2);
  });
});
