import { invoke } from "@tauri-apps/api/core";
import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { IndicOutputField } from "@/components/sections/IndicOutputField";
import { useWritingSettings } from "@/state/writingSettings";
import { defaultWritingSettings, mergeWritingSettings } from "@/types/writing";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

beforeEach(() => {
  vi.clearAllMocks();
  useWritingSettings.setState({ loaded: true, settings: defaultWritingSettings });
});
function click(name: string | RegExp) {
  fireEvent.click(screen.getByRole("button", { name }));
}

it("saves rapid edits independently through the shared queue while Polish is off", async () => {
  render(<IndicOutputField speechLanguage="auto" ownPolish={false} disabled={false} />);
  expect(screen.queryByText("Script")).toBeNull();
  click(/Language output/);
  expect(screen.getByText(/apply when you turn on Polish/)).toBeTruthy();
  click("Dari (।)");
  click("Hindi");
  click("हिन्दी (०१२३)");
  click("Urdu");
  click("English letters (Urdu)");
  fireEvent.click(screen.getByRole("switch"));
  click("Bangla");
  expect(screen.getByRole("button", { name: "Dari (।)" }).getAttribute("aria-pressed")).toBe(
    "true",
  );
  await useWritingSettings.getState().flush();
  expect(invoke).toHaveBeenLastCalledWith("update_writing_settings", {
    settings: expect.objectContaining({
      indic_output: {
        bn: expect.objectContaining({ punctuation: "native" }),
        hi: expect.objectContaining({ numerals: "native" }),
        ur: expect.objectContaining({ script: "romanized", english_terms: "keep_latin" }),
      },
    }),
  });
});

it("tracks the selected language and hides the inactive hint for own Polish", () => {
  const view = render(<IndicOutputField speechLanguage="hi_IN" ownPolish disabled={false} />);
  click(/Language output/);
  expect(screen.getByText("Danda (।)")).toBeTruthy();
  expect(screen.queryByText(/apply when you turn on Polish/)).toBeNull();
  view.rerender(<IndicOutputField speechLanguage="ur-PK" ownPolish disabled={false} />);
  expect(screen.getByText("Urdu stop (۔)")).toBeTruthy();
});

it("deep merges legacy and partial settings without sharing defaults", () => {
  expect(mergeWritingSettings({})).toEqual(defaultWritingSettings);
  const merged = mergeWritingSettings({
    indic_output: { bn: { script: "native" }, hi: { numerals: "latin" } },
  });
  expect(merged.indic_output.bn).toEqual({
    ...defaultWritingSettings.indic_output.bn,
    script: "native",
  });
  expect(merged.indic_output.hi.numerals).toBe("latin");
  expect(merged.indic_output.ur).toEqual(defaultWritingSettings.indic_output.ur);
});
