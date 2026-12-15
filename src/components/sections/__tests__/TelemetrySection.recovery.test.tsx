import { mockIPC } from "@tauri-apps/api/mocks";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { toast } from "sonner";
import { expect, it, vi } from "vitest";
import { TelemetrySection } from "@/components/sections/TelemetrySection";

vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));

it.each(["session off", "still on", "unreadable"] as const)(
  "checks native state after a rejected decline: %s",
  async (outcome) => {
    const writes: unknown[] = [];
    mockIPC((command, args) => {
      if (command === "get_telemetry_status") {
        if (writes.length && outcome === "unreadable") throw new Error("Read unavailable");
        const declined = writes.length > 0 && outcome === "session off";
        return { enabled: !declined, consent_required: declined, available: true };
      }
      if (command === "set_telemetry_consent") {
        writes.push(args);
        throw new Error("Write unavailable");
      }
      return null;
    });
    render(<TelemetrySection bare />);
    const control = screen.getByRole("switch");
    await waitFor(() => expect(control).toBeEnabled());
    expect(control).toBeChecked();
    fireEvent.click(control);
    await waitFor(() => expect(toast.error).toHaveBeenCalled());
    expect(control).toBeEnabled();
    expect(writes).toEqual([{ enabled: false }]);
    if (outcome === "session off") {
      expect(control).not.toBeChecked();
      expect(toast.error).toHaveBeenCalledWith(expect.stringContaining("off for this session"));
    } else {
      expect(control).toBeChecked();
      expect(toast.error).toHaveBeenCalledWith("Could not save privacy settings.");
    }
    expect(toast.success).not.toHaveBeenCalled();
  },
);
