import { render, screen } from "@testing-library/react";
import type { Dispatch, SetStateAction } from "react";
import { describe, expect, it, vi } from "vitest";
import type { ShortcutActionDefinition, ShortcutBinding } from "@/types/shortcuts";
import { ShortcutActionRow } from "./ShortcutActionRow";
import type { EditingCapture } from "./shortcutUtils";

vi.mock("@/components/HotkeyInput", () => ({
  HotkeyInput: () => <div data-testid="hotkey-input" />,
}));

const action: ShortcutActionDefinition = {
  action: "copy_last_transcription",
  label: "Copy last transcription",
  description: "Copy the most recent transcript.",
  section: "Clipboard",
  recommended_trigger: "pressed",
  allows_single_key: true,
};

const binding: ShortcutBinding = {
  id: "binding-1",
  action: action.action,
  shortcut: "CommandOrControl+Shift+C",
  trigger: "pressed",
  enabled: true,
  allow_risky_combo: false,
};

const noopDispatch: Dispatch<SetStateAction<EditingCapture | null>> = () => undefined;

function renderRow(editingCapture: EditingCapture | null) {
  return render(
    <ShortcutActionRow
      pane
      action={action}
      bindings={[binding]}
      editingCapture={editingCapture}
      savingBindingId={null}
      editingDisabled={false}
      isCapturing={false}
      addDraftBinding={vi.fn()}
      startEditing={vi.fn()}
      saveEdit={vi.fn()}
      cancelEdit={vi.fn()}
      deleteBinding={vi.fn()}
      setEditingCapture={noopDispatch}
    />,
  );
}

describe("ShortcutActionRow", () => {
  it("uses the compact grid in pane mode when not editing", () => {
    renderRow(null);

    const row = screen.getByRole("group", { name: "Copy last transcript" });
    expect(row.className).toContain("grid-cols-[1fr_auto]");
    expect(row.className).not.toContain("flex-col");
  });

  it("stacks full-width in pane mode while its binding is being edited", () => {
    renderRow({
      bindingId: binding.id,
      combo: "",
      bareModifier: null,
      allowRiskyCombo: false,
    });

    const row = screen.getByRole("group", { name: "Copy last transcript" });
    expect(row).toHaveClass("flex", "flex-col", "gap-2", "py-[13px]");
    expect(row.className).not.toContain("grid-cols-[1fr_auto]");
    expect(screen.getByTestId("hotkey-input")).toBeInTheDocument();
  });
});
