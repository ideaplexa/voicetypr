import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { expect, it, vi } from "vitest";
import { AgentNoteSetting } from "@/components/polish/AgentNoteSetting";
import { DEFAULT_AGENT_NOTE_LINE, defaultWritingSettings, type AgentNote } from "@/types/writing";

function Harness({ onSave }: { onSave: (value: AgentNote) => void }) {
  const [value, setValue] = useState(defaultWritingSettings.agent_note);
  return <AgentNoteSetting value={value} onChange={({ agent_note }) => { setValue(agent_note); onSave(agent_note); }} />;
}

it("keeps the AI-app note input hidden until the note is on", async () => {
  const save = vi.fn();
  render(<Harness onSave={save} />);
  expect(screen.getByRole("switch", { name: "AI-app note" })).toHaveAttribute("aria-checked", "false");
  expect(screen.queryByRole("textbox", { name: "AI-app note text" })).toBeNull();
  await userEvent.setup().click(screen.getByRole("switch", { name: "AI-app note" }));
  expect(screen.getByRole("textbox", { name: "AI-app note text" })).toHaveValue(DEFAULT_AGENT_NOTE_LINE);
});

it("normalizes the exact line once the field is left", () => {
  const save = vi.fn();
  render(<Harness onSave={save} />);
  fireEvent.click(screen.getByRole("switch", { name: "AI-app note" }));
  const field = screen.getByRole("textbox", { name: "AI-app note text" });
  fireEvent.change(field, { target: { value: " Dictated,\n  please   ask " } });
  fireEvent.blur(field);
  expect(field).toHaveValue("Dictated, please ask");
  expect(save).toHaveBeenLastCalledWith({ enabled: true, line: "Dictated, please ask" });
});
