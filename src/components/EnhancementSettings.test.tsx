import { fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { expect, it, vi } from "vitest";
import { EnhancementSettings } from "@/components/EnhancementSettings";
import type { EnhancementPreset } from "@/types/ai";
import { defaultWritingSettings } from "@/types/writing";

function renderSettings({
  preset = "CleanDictation" as EnhancementPreset,
  aiFormattingEnabled = true,
  cleanDictationEnabled = false,
  speechLanguage = "en",
  finalTextLanguage = "same_as_transcript",
} = {}) {
  const onPresetChange = vi.fn();
  const view = render(
    <EnhancementSettings
      preset={preset}
      finalTextLanguage={finalTextLanguage}
      writingSettings={defaultWritingSettings}
      aiFormattingEnabled={aiFormattingEnabled}
      cleanDictationEnabled={cleanDictationEnabled}
      speechLanguage={speechLanguage}
      onPresetChange={onPresetChange}
      onFinalTextLanguageChange={vi.fn()}
      onWritingSettingsChange={vi.fn()}
    />,
  );
  return { onPresetChange, ...view };
}

it("shows exactly the five Polish styles with no competing Off choice and a compact preview", () => {
  renderSettings();
  const styles = screen.getByRole("group", { name: "Style" });
  expect(within(styles).getAllByRole("button").map((button) => button.textContent)).toEqual([
    "Clean", "Writing", "Notes", "Message", "Code",
  ]);
  expect(within(styles).queryByRole("button", { name: "Off" })).toBeNull();
  expect(screen.getByText("“um so let's ship it tomorrow”")).toBeTruthy();
  expect(screen.getByText("“Let's ship it tomorrow.”")).toBeTruthy();
});

it("updates the one-line before-after preview with the selected style", async () => {
  function Harness() {
    const [preset, setPreset] = useState<EnhancementPreset>("CleanDictation");
    return <EnhancementSettings preset={preset} finalTextLanguage="same_as_transcript"
      writingSettings={defaultWritingSettings} aiFormattingEnabled onPresetChange={setPreset}
      onFinalTextLanguageChange={vi.fn()} onWritingSettingsChange={vi.fn()} />;
  }
  render(<Harness />);
  await userEvent.setup().click(screen.getByRole("button", { name: "Message" }));
  expect(screen.getByText("“hey can you send the file”")).toBeTruthy();
  expect(screen.getByText("“Hey! Can you send the file?”")).toBeTruthy();
});

it("shows Clean as the inactive visual style while Polish is off without saving over it", () => {
  const { onPresetChange } = renderSettings({ preset: "PersonalDictation", aiFormattingEnabled: false });
  const clean = screen.getByRole("button", { name: "Clean" });
  expect(clean).toHaveAttribute("aria-pressed", "true");
  expect(clean).toBeDisabled();
  expect(onPresetChange).not.toHaveBeenCalled();
});

it("allows only Clean for on-device cleanup when no AI provider is ready", () => {
  renderSettings({ preset: "CleanDictation", aiFormattingEnabled: false, cleanDictationEnabled: true });
  const styles = screen.getByRole("group", { name: "Style" });
  expect(within(styles).getByRole("button", { name: "Clean" })).not.toBeDisabled();
  expect(within(styles).getByRole("button", { name: "Writing" })).toBeDisabled();
  expect(within(styles).getByRole("button", { name: "Notes" })).toBeDisabled();
});

it("uses Same as I speak in the final-language selector", () => {
  renderSettings();
  expect(screen.getByRole("combobox", { name: "Final language: Same as I speak" })).toHaveTextContent("Same as I speak");
});

it("keeps Indic output progressive rather than visible for European-only dictation", () => {
  const view = renderSettings({ speechLanguage: "en" });
  expect(screen.queryByText("Language output")).toBeNull();
  view.rerender(<EnhancementSettings preset="CleanDictation" finalTextLanguage="same_as_transcript"
    writingSettings={defaultWritingSettings} aiFormattingEnabled speechLanguage="hi_IN"
    onPresetChange={vi.fn()} onFinalTextLanguageChange={vi.fn()} onWritingSettingsChange={vi.fn()} />);
  expect(screen.getByText("Language output")).toBeTruthy();
});

it("saves a style choice through the existing enhancement contract", async () => {
  const { onPresetChange } = renderSettings();
  const user = userEvent.setup();
  await user.click(screen.getByRole("button", { name: "Writing" }));
  expect(onPresetChange).toHaveBeenCalledWith("Writing");
  fireEvent.click(screen.getByRole("button", { name: "Code" }));
  expect(onPresetChange).toHaveBeenLastCalledWith("Code");
});
