import { fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, it, vi } from "vitest";
import { EnhancementSettings } from "@/components/EnhancementSettings";
import { useState } from "react";
import { DEFAULT_AGENT_NOTE_LINE, defaultWritingSettings, mergeWritingSettings, type WritingSettings } from "@/types/writing";

const rules = [
  { app_name: "Slack", preset: "Message", enabled: true, press_enter: false, delivery_mode: "text" },
  { app_name: "Cursor", preset: "Code", enabled: false, press_enter: true, delivery_mode: "text" },
] as const;

function renderStyles(disabled = false) {
  const change = vi.fn();
  render(<EnhancementSettings preset="CleanDictation" finalTextLanguage="same_as_transcript"
    writingSettings={{ ...defaultWritingSettings, app_formatting_rules: [...rules] }}
    aiFormattingEnabled onPresetChange={vi.fn()}
    onFinalTextLanguageChange={vi.fn()} onWritingSettingsChange={change} writingSettingsDisabled={disabled} />);
  return change;
}

it("allows only Clean for on-device cleanup when no AI provider is ready", () => {
  render(<EnhancementSettings preset="PersonalDictation" finalTextLanguage="same_as_transcript"
    writingSettings={defaultWritingSettings}
    aiFormattingEnabled={false} cleanDictationEnabled onPresetChange={vi.fn()}
    onFinalTextLanguageChange={vi.fn()} onWritingSettingsChange={vi.fn()} />);
  const styles = screen.getByRole("group", { name: "Default style" });
  expect(within(styles).getByRole("button", { name: "Clean" })).not.toBeDisabled();
  expect(within(styles).getByRole("button", { name: "Writing" })).toBeDisabled();
  expect(within(styles).getByRole("button", { name: "Notes" })).toBeDisabled();
});

it("renders each app's name, visible style, switch and delete button together in one compact row", () => {
  renderStyles();
  rules.forEach((rule, index) => {
    const name = screen.getByRole("textbox", { name: `App name ${index + 1}` });
    const style = screen.getByRole("combobox", { name: `Style for ${rule.app_name}` });
    const enabled = screen.getByRole("switch", { name: `Enable ${rule.app_name} style` });
    const remove = screen.getByRole("button", { name: `Delete ${rule.app_name} style` });
    const row = name.parentElement!;
    expect(row.parentElement).toHaveClass("rounded-[8px]", "bg-muted", "px-2.5", "py-2");
    expect(row).toHaveClass("flex", "items-center");
    expect(row).not.toHaveClass("flex-wrap");
    expect(Array.from(row.children).filter((child) => child.getAttribute("aria-hidden") !== "true")).toEqual([name, style, enabled, remove]);
    expect(name).toHaveClass("min-w-0", "flex-1");
    expect(style).toHaveTextContent(rule.preset);
    expect(enabled).toHaveAttribute("aria-checked", String(rule.enabled));
  });
  expect(screen.queryByText("Enabled")).not.toBeInTheDocument();
});

it("retains app editing, style selection, enable and delete behavior", async () => {
  const change = renderStyles();
  const user = userEvent.setup();
  fireEvent.change(screen.getByRole("textbox", { name: "App name 1" }), { target: { value: "Mail" } });
  expect(change).toHaveBeenLastCalledWith({ app_formatting_rules: [{ ...rules[0], app_name: "Mail" }, rules[1]] });
  await user.click(screen.getByRole("combobox", { name: "Style for Slack" }));
  await user.click(await screen.findByRole("option", { name: "Writing" }));
  expect(change).toHaveBeenLastCalledWith({ app_formatting_rules: [{ ...rules[0], preset: "Writing" }, rules[1]] });
  await user.click(screen.getByRole("switch", { name: "Enable Slack style" }));
  expect(change).toHaveBeenLastCalledWith({ app_formatting_rules: [{ ...rules[0], enabled: false }, rules[1]] });
  await user.click(screen.getByRole("button", { name: "Delete Slack style" }));
  expect(change).toHaveBeenLastCalledWith({ app_formatting_rules: [rules[1]] });
});

it("shows each app's Enter after pasting under its row, off unless the user turned it on", () => {
  renderStyles();
  expect(screen.getByRole("switch", { name: "Press Enter after pasting in Slack" })).toHaveAttribute("aria-checked", "false");
  expect(screen.getByRole("switch", { name: "Press Enter after pasting in Cursor" })).toHaveAttribute("aria-checked", "true");
  expect(screen.getAllByText("Press Enter after pasting")).toHaveLength(2);
});

it("turns Enter after pasting on for one app without touching its style", async () => {
  const change = renderStyles();
  await userEvent.setup().click(screen.getByRole("switch", { name: "Press Enter after pasting in Slack" }));
  expect(change).toHaveBeenLastCalledWith({ app_formatting_rules: [{ ...rules[0], press_enter: true }, rules[1]] });
});

it("adds a new app with Enter after pasting off", async () => {
  const change = renderStyles();
  await userEvent.setup().click(screen.getByRole("button", { name: "Add override" }));
  expect(change).toHaveBeenLastCalledWith({ app_formatting_rules: [...rules, { app_name: "", preset: "CleanDictation", enabled: true, press_enter: false, delivery_mode: "text" }] });
});

it("switches one app to audio clip delivery, hiding its style but keeping Enter after pasting", async () => {
  const change = renderStyles();
  expect(screen.getByRole("combobox", { name: "Style for Slack" })).toBeInTheDocument();
  expect(screen.queryByText("Skips transcription and pastes your voice clip.")).not.toBeInTheDocument();
  const delivery = screen.getByRole("group", { name: "Delivery for Slack" });
  await userEvent.setup().click(within(delivery).getByRole("button", { name: "Send audio clip" }));
  expect(change).toHaveBeenLastCalledWith({ app_formatting_rules: [{ ...rules[0], delivery_mode: "audio_clip" }, rules[1]] });
});

it("hides the style picker in audio mode while the Enter switch stays available", async () => {
  const change = vi.fn();
  render(<EnhancementSettings preset="CleanDictation" finalTextLanguage="same_as_transcript"
    writingSettings={{ ...defaultWritingSettings, app_formatting_rules: [{ ...rules[0], delivery_mode: "audio_clip" as const }] }}
    aiFormattingEnabled onPresetChange={vi.fn()}
    onFinalTextLanguageChange={vi.fn()} onWritingSettingsChange={change} />);
  expect(screen.queryByRole("combobox", { name: "Style for Slack" })).not.toBeInTheDocument();
  expect(screen.getByText("Skips transcription and pastes your voice clip.")).toBeInTheDocument();
  const enter = screen.getByRole("switch", { name: "Press Enter after pasting in Slack" });
  expect(enter).toHaveAttribute("aria-checked", "false");
  await userEvent.setup().click(enter);
  expect(change).toHaveBeenLastCalledWith({ app_formatting_rules: [{ ...rules[0], delivery_mode: "audio_clip", press_enter: true }] });
  const delivery = screen.getByRole("group", { name: "Delivery for Slack" });
  await userEvent.setup().click(within(delivery).getByRole("button", { name: "Dictate text" }));
  expect(change).toHaveBeenLastCalledWith({ app_formatting_rules: [{ ...rules[0], delivery_mode: "text" }] });
});

it("disables every app-rule control while settings are unavailable", () => {
  renderStyles(true);
  expect(screen.getByRole("textbox", { name: "App name 1" })).toBeDisabled();
  expect(screen.getByRole("combobox", { name: "Style for Slack" })).toBeDisabled();
  expect(screen.getByRole("switch", { name: "Enable Slack style" })).toHaveAttribute("aria-disabled", "true");
  expect(screen.getByRole("button", { name: "Delete Slack style" })).toBeDisabled();
  expect(screen.getByRole("switch", { name: "Press Enter after pasting in Slack" })).toHaveAttribute("aria-disabled", "true");
});

it("shows the note for AI apps off, with the exact line it would add", () => {
  renderStyles();
  expect(screen.getByRole("switch", { name: "Note for AI apps" })).toHaveAttribute("aria-checked", "false");
  expect(screen.getByRole("textbox", { name: "Line for AI apps" })).toHaveValue(DEFAULT_AGENT_NOTE_LINE);
});

function NoteSettings({ onSave }: { onSave: (settings: WritingSettings) => void }) {
  const [settings, setSettings] = useState<WritingSettings>(defaultWritingSettings);
  return <EnhancementSettings preset="CleanDictation" finalTextLanguage="same_as_transcript" writingSettings={settings}
    aiFormattingEnabled onPresetChange={vi.fn()} onFinalTextLanguageChange={vi.fn()}
    onWritingSettingsChange={(patch) => { const next = { ...settings, ...patch }; setSettings(next); onSave(next); }} />;
}

it("turns the note for AI apps on and keeps it on while the line is edited", async () => {
  const save = vi.fn();
  render(<NoteSettings onSave={save} />);
  await userEvent.setup().click(screen.getByRole("switch", { name: "Note for AI apps" }));
  fireEvent.change(screen.getByRole("textbox", { name: "Line for AI apps" }), { target: { value: "Voice dictated, ask if unclear" } });
  expect(save).toHaveBeenLastCalledWith(expect.objectContaining({ agent_note: { enabled: true, line: "Voice dictated, ask if unclear" } }));
  expect(screen.getByRole("switch", { name: "Note for AI apps" })).toHaveAttribute("aria-checked", "true");
});

it("shows the exact line that will be added once the field is left", () => {
  const save = vi.fn();
  render(<NoteSettings onSave={save} />);
  const field = screen.getByRole("textbox", { name: "Line for AI apps" });
  fireEvent.change(field, { target: { value: "  " } });
  fireEvent.blur(field);
  expect(field).toHaveValue(DEFAULT_AGENT_NOTE_LINE);
  fireEvent.change(field, { target: { value: " Dictated,\n  please   ask " } });
  fireEvent.blur(field);
  expect(field).toHaveValue("Dictated, please ask");
  expect(save).toHaveBeenLastCalledWith(expect.objectContaining({ agent_note: { enabled: false, line: "Dictated, please ask" } }));
});

it("keeps the note off for settings saved before it existed", () => {
  const { agent_note: _removed, ...old } = defaultWritingSettings;
  expect(mergeWritingSettings(old).agent_note).toEqual({ enabled: false, line: DEFAULT_AGENT_NOTE_LINE });
});

it("reads rules saved before delivery modes existed as text dictation", () => {
  const legacy = {
    ...defaultWritingSettings,
    app_formatting_rules: [{ app_name: "Slack", preset: "Message", enabled: true, press_enter: true }],
  } as unknown as Partial<typeof defaultWritingSettings>;
  const merged = mergeWritingSettings(legacy);
  expect(merged.app_formatting_rules).toEqual([
    { app_name: "Slack", preset: "Message", enabled: true, press_enter: true, delivery_mode: "text" },
  ]);
});
