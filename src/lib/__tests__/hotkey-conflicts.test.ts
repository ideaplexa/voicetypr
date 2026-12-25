import { describe, expect, it } from "vitest";
import { checkForSystemConflict } from "@/lib/hotkey-conflicts";

describe("checkForSystemConflict normalized modifiers", () => {
  it("catches Windows Ctrl+Alt+Delete in Tauri shortcut format", () => {
    expect(checkForSystemConflict("CommandOrControl+Alt+Delete", "windows")).toMatchObject({
      description: "Windows Security Options",
      severity: "error",
    });
  });

  it("catches Windows Ctrl+Shift+Escape in Tauri shortcut format", () => {
    expect(checkForSystemConflict("CommandOrControl+Shift+Escape", "windows")).toMatchObject({
      description: "Windows Task Manager",
      severity: "error",
    });
  });

  it("catches macOS Cmd+Option+Escape when Option is normalized to Alt", () => {
    expect(checkForSystemConflict("CommandOrControl+Alt+Escape", "macos")).toMatchObject({
      description: "macOS Force Quit",
      severity: "error",
    });
  });

  it("keeps Command and Control distinct on macOS", () => {
    expect(checkForSystemConflict("CommandOrControl+Q", "macos")?.description).toBe(
      "macOS Quit Application",
    );
    expect(checkForSystemConflict("CommandOrControl+Control+Q", "macos")?.description).toBe(
      "macOS Lock Screen",
    );
  });
});
