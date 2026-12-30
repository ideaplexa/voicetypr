import { act, fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { HotkeyStep } from "./HotkeyStep";

vi.mock("@/lib/platform", () => ({ isMacOS: false, isWindows: true }));
const invoke = vi.fn<(command: string, args?: unknown) => Promise<unknown>>();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (command: string, args?: unknown) => invoke(command, args),
}));

const refusal = {
  ok: false,
  reason: "lone_modifier_unreliable",
  message: "Windows can miss a single key tap. Use Ctrl + Space or another two-key shortcut.",
  suggested: "Control+Space",
};

function renderStep(props: Partial<Parameters<typeof HotkeyStep>[0]> = {}) {
  const onHotkeyChange = vi.fn();
  const onNext = vi.fn();
  render(
    <HotkeyStep
      hotkey=""
      holdToTalk={false}
      capturedBareModifier={{ modifier: "alt", side: "right" }}
      onHotkeyChange={onHotkeyChange}
      onEditingChange={vi.fn()}
      onBareModifier={vi.fn()}
      onHoldToTalkChange={vi.fn()}
      onBack={vi.fn()}
      onNext={onNext}
      nextDisabled={false}
      saving={false}
      {...props}
    />,
  );
  return { onHotkeyChange, onNext };
}

describe("HotkeyStep recording shortcut verdict", () => {
  beforeEach(() => {
    invoke.mockReset();
  });

  it("shows the refusal, blocks saving and offers the default instead", async () => {
    invoke.mockResolvedValue(refusal);
    const { onHotkeyChange } = renderStep();

    expect(await screen.findByText(refusal.message)).toBeInTheDocument();
    expect(invoke).toHaveBeenCalledWith("check_recording_shortcut", {
      shortcut: { kind: "lone_modifier", modifier: "alt", side: "right", gesture: "tap" },
    });
    expect(screen.getByRole("button", { name: "Save shortcut" })).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Use Ctrl + Space" }));
    expect(onHotkeyChange).toHaveBeenCalledWith("Control+Space");
  });

  it("keeps Save off until the shortcut is accepted, then lets it be saved", async () => {
    let accept: (verdict: unknown) => void = () => undefined;
    invoke.mockReturnValue(new Promise((resolve) => (accept = resolve)));
    const { onNext } = renderStep({ hotkey: "Control+Space", capturedBareModifier: null });

    expect(invoke).toHaveBeenCalledWith("check_recording_shortcut", {
      shortcut: { kind: "combo", shortcut: "Control+Space" },
    });
    expect(screen.getByRole("button", { name: "Save shortcut" })).toBeDisabled();

    await act(async () => accept({ ok: true }));
    expect(screen.getByRole("button", { name: "Save shortcut" })).toBeEnabled();
    expect(screen.queryByText(refusal.message)).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Save shortcut" }));
    expect(onNext).toHaveBeenCalled();
  });

  it("does not offer Save when the shortcut could not be checked", async () => {
    invoke.mockRejectedValue(new Error("ipc down"));
    renderStep();

    expect(
      await screen.findByText("Voicetypr couldn’t check this shortcut. Try it again or pick another."),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save shortcut" })).toBeDisabled();
  });
});
