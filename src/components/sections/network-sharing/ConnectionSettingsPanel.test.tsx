import { act, fireEvent, render, screen } from "@testing-library/react";
import type { ComponentProps } from "react";
import { describe, expect, it, vi } from "vitest";
import { ConnectionSettingsPanel } from "./ConnectionSettingsPanel";

function props(
  overrides: Partial<ComponentProps<typeof ConnectionSettingsPanel>> = {},
): ComponentProps<typeof ConnectionSettingsPanel> {
  return {
    pane: true,
    rows: "password",
    enabled: true,
    port: "47842",
    savedPort: "47842",
    password: "",
    savedPassword: "",
    showPassword: false,
    savingPort: false,
    savingPassword: false,
    savingModelControl: false,
    passwordConfigured: true,
    allowModelControl: false,
    onPortChange: vi.fn(),
    onPasswordChange: vi.fn(),
    onTogglePasswordVisibility: vi.fn(),
    onSavePort: vi.fn(),
    onSavePassword: vi.fn(),
    onToggleModelControl: vi.fn(),
    ...overrides,
  };
}

const openEditor = () => fireEvent.click(screen.getByRole("button", { name: "Change" }));

describe("ConnectionSettingsPanel password saves", () => {
  it.each([
    [true, false],
    [false, true],
  ])("closes the editor only when the save reports %s", async (saved, staysOpen) => {
    let finish!: (value: boolean) => void;
    const onSavePassword = vi.fn(() => new Promise<boolean>((resolve) => (finish = resolve)));
    render(<ConnectionSettingsPanel {...props({ password: "secret", onSavePassword })} />);
    openEditor();
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(screen.getByRole("button", { name: "Save" })).toBeInTheDocument();

    await act(async () => finish(saved));

    expect(screen.queryByRole("button", { name: "Save" }) !== null).toBe(staysOpen);
  });

  it("ignores Enter and disables Remove while a password save is in flight", () => {
    const onSavePassword = vi.fn();
    const { rerender } = render(<ConnectionSettingsPanel {...props({ onSavePassword })} />);
    openEditor();
    rerender(<ConnectionSettingsPanel {...props({ onSavePassword, savingPassword: true })} />);
    expect(screen.getByRole("button", { name: "Remove" })).toBeDisabled();
    rerender(
      <ConnectionSettingsPanel
        {...props({ onSavePassword, savingPassword: true, password: "secret" })}
      />,
    );
    fireEvent.keyDown(screen.getByLabelText("Password (Optional)"), { key: "Enter" });
    expect(onSavePassword).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.getByRole("button", { name: "Change" })).toBeDisabled();
  });

  it("ignores Enter on the port while a port save is in flight", () => {
    const onSavePort = vi.fn();
    render(
      <ConnectionSettingsPanel
        {...props({ rows: "advanced", port: "5000", savingPort: true, onSavePort })}
      />,
    );
    fireEvent.keyDown(screen.getByLabelText("Port"), { key: "Enter" });
    expect(onSavePort).not.toHaveBeenCalled();
  });
});
