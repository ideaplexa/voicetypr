import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { invoke } from "@tauri-apps/api/core";
import { beforeEach, expect, it, vi } from "vitest";
import { defaultWritingSettings } from "@/types/writing";
import { useWritingSettings } from "@/state/writingSettings";
import { VoiceCommandsCard } from "./VoiceCommandsCard";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

beforeEach(() => {
  useWritingSettings.setState({ settings: defaultWritingSettings, loaded: true });
  vi.mocked(invoke).mockImplementation(async (command: string) =>
    command === "get_spoken_punctuation_commands"
      ? [
          {
            code: "en",
            prefix: "punctuate",
            escape: "literal",
            commands: [{ phrases: ["comma"], symbol: ",", trigger: "anywhere" }],
          },
        ]
      : undefined,
  );
});

it("loads the punctuation list only when opened and saves its switch on its own", async () => {
  const user = userEvent.setup();
  render(<VoiceCommandsCard />);
  expect(invoke).not.toHaveBeenCalledWith("get_spoken_punctuation_commands");

  await user.click(screen.getByRole("button", { name: "Show commands" }));
  expect(await screen.findByRole("cell", { name: "comma" })).toBeInTheDocument();

  const punctuation = screen.getByRole("switch", { name: "Spoken punctuation" });
  await user.click(punctuation);
  await waitFor(() => expect(punctuation).toBeChecked());
  expect(useWritingSettings.getState().settings).toMatchObject({
    spoken_punctuation: true,
    editing_commands: defaultWritingSettings.editing_commands,
  });
});
