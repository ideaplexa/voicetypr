import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { expect, it, vi } from "vitest";
import { AgentNoteSetting } from "./AgentNoteSetting";
import { DEFAULT_AGENT_NOTE_LINE, defaultWritingSettings, type AgentNote } from "@/types/writing";

function Harness({ onSave }: { onSave: (value: AgentNote) => void }) {
  const [value, setValue] = useState(defaultWritingSettings.agent_note);
  return <AgentNoteSetting value={value} onChange={({ agent_note }) => { setValue(agent_note); onSave(agent_note); }} />;
}

it("keeps the AI prefix input hidden until the prefix is on", async () => {
  const save = vi.fn();
  render(<Harness onSave={save} />);
  expect(
    screen.getByText(
      "Adds a short prefix when dictating into AI apps so they know it came from voice and handle speech quirks better.",
    ),
  ).toBeInTheDocument();
  expect(screen.getByRole("switch", { name: "Dictation prefix for AI apps" })).toHaveAttribute("aria-checked", "false");
  expect(screen.queryByRole("textbox", { name: "Dictation prefix for AI apps text" })).toBeNull();
  await userEvent.setup().click(screen.getByRole("switch", { name: "Dictation prefix for AI apps" }));
  expect(screen.getByRole("textbox", { name: "Dictation prefix for AI apps text" })).toHaveValue(DEFAULT_AGENT_NOTE_LINE);
});

it("normalizes the exact line once the field is left", () => {
  const save = vi.fn();
  render(<Harness onSave={save} />);
  fireEvent.click(screen.getByRole("switch", { name: "Dictation prefix for AI apps" }));
  const field = screen.getByRole("textbox", { name: "Dictation prefix for AI apps text" });
  fireEvent.change(field, { target: { value: " Dictated,\n  please   ask " } });
  fireEvent.blur(field);
  expect(field).toHaveValue("Dictated, please ask");
  expect(save).toHaveBeenLastCalledWith({
    ...defaultWritingSettings.agent_note,
    enabled: true,
    line: "Dictated, please ask",
  });
});

it("controls frequency, built-in destinations, and specific website targets", async () => {
  const save = vi.fn();
  const user = userEvent.setup();
  render(<Harness onSave={save} />);
  await user.click(screen.getByRole("switch", { name: "Dictation prefix for AI apps" }));

  await user.click(screen.getByRole("button", { name: "Every dictation" }));
  expect(save).toHaveBeenLastCalledWith(expect.objectContaining({ frequency: "every_dictation" }));

  await user.click(screen.getByRole("switch", { name: "Use built-in AI apps and sites" }));
  expect(save).toHaveBeenLastCalledWith(expect.objectContaining({ use_default_ai_apps: false }));

  const target = screen.getByRole("combobox", { name: "Add app for the dictation prefix" });
  fireEvent.change(target, { target: { value: "https://www.linear.app/team/issue?x=1" } });
  fireEvent.keyDown(target, { key: "Enter" });
  expect(await screen.findByText("linear.app")).toBeTruthy();
  expect(save).toHaveBeenLastCalledWith(expect.objectContaining({ targets: ["linear.app"] }));

  await user.click(screen.getByRole("button", { name: "Remove linear.app" }));
  expect(save).toHaveBeenLastCalledWith(expect.objectContaining({ targets: [] }));
});

it("offers common websites in the target picker", async () => {
  const save = vi.fn();
  const user = userEvent.setup();
  render(<Harness onSave={save} />);
  await user.click(screen.getByRole("switch", { name: "Dictation prefix for AI apps" }));
  await user.click(screen.getByRole("button", { name: "Add app for the dictation prefix suggestions" }));
  await user.click(await screen.findByRole("option", { name: /chatgpt\.com/ }));
  expect(save).toHaveBeenLastCalledWith(expect.objectContaining({ targets: ["chatgpt.com"] }));
});
