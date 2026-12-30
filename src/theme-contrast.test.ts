import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const css = readFileSync("src/globals.css", "utf8");

function token(theme: ":root" | ".dark", name: string): string {
  const block = css.slice(css.indexOf(`${theme} {`));
  const value = new RegExp(`--${name}: (#[0-9a-fA-F]{6});`).exec(block.slice(0, block.indexOf("}")))?.[1];
  if (!value) throw new Error(`--${name} is not a hex colour in ${theme}`);
  return value;
}

function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5].map((at) => {
    const channel = parseInt(hex.slice(at, at + 2), 16) / 255;
    return channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrast(a: string, b: string): number {
  const [light, dark] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (light + 0.05) / (dark + 0.05);
}

describe.each([":root", ".dark"] as const)("%s contrast", (theme) => {
  it.each(["card", "background", "muted"])("shows an off switch against %s (WCAG 1.4.11)", (surface) => {
    expect(contrast(token(theme, "switch-off"), token(theme, surface))).toBeGreaterThanOrEqual(3);
  });

  it("shows the white thumb on an off switch", () => {
    expect(contrast(token(theme, "switch-off"), "#ffffff")).toBeGreaterThanOrEqual(3);
  });

  it.each([
    ["warn", "warn-bg"],
    ["warn", "card"],
    ["sage", "sage-bg"],
    ["sage", "card"],
    ["destructive", "card"],
  ])("keeps %s text readable on %s (WCAG 1.4.3)", (text, surface) => {
    expect(contrast(token(theme, text), token(theme, surface))).toBeGreaterThanOrEqual(4.5);
  });
});
