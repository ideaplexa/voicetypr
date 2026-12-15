import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { MicrophoneSelection } from "./MicrophoneSelection";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));
vi.mock("sonner", () => ({ toast: { info: vi.fn(), error: vi.fn() } }));

type DevicesListener = (event: { payload: string[] }) => void;

function mockSystem(state: { devices: string[]; systemDefault: string }) {
  vi.mocked(invoke).mockImplementation(async (command) => {
    if (command === "get_audio_devices") return state.devices;
    if (command === "get_current_audio_device") return state.systemDefault;
    return null;
  });
}

describe("MicrophoneSelection", () => {
  let devicesChanged: DevicesListener | undefined;

  beforeEach(() => {
    vi.clearAllMocks();
    devicesChanged = undefined;
    vi.mocked(listen).mockImplementation(async (_event, handler) => {
      devicesChanged = handler as unknown as DevicesListener;
      return () => {};
    });
  });

  it("distinguishes the system default from a named default by keyboard", async () => {
    mockSystem({ devices: ["default", "Studio"], systemDefault: "Studio" });
    const change = vi.fn();
    const user = userEvent.setup();
    render(<MicrophoneSelection value="Studio" onValueChange={change} />);
    const picker = screen.getByRole("combobox");
    await waitFor(() => expect(picker).toBeEnabled());
    await user.click(picker);
    await user.click(screen.getByPlaceholderText("Search microphone..."));
    await user.keyboard("{Home}{ArrowDown}{Enter}");
    expect(change.mock.calls).toEqual([["default"]]);
    await user.click(picker);
    await user.click(screen.getByPlaceholderText("Search microphone..."));
    await user.keyboard("{Home}{Enter}");
    expect(change.mock.calls).toEqual([["default"], [undefined]]);
  });

  it("ranks names by their original text, not the picker ID", async () => {
    mockSystem({ devices: ["default", ":default", "Studio"], systemDefault: "Studio" });
    const change = vi.fn();
    const user = userEvent.setup();
    render(<MicrophoneSelection onValueChange={change} />);
    const picker = screen.getByRole("combobox");
    await waitFor(() => expect(picker).toBeEnabled());
    await user.click(picker);
    await user.type(screen.getByPlaceholderText("Search microphone..."), ":default{Enter}");
    expect(change.mock.calls).toEqual([[":default"]]);
  });

  it("shows which microphone System Default uses and follows a change", async () => {
    const system = { devices: ["Wireless Microphone", "MacBook Pro Microphone"], systemDefault: "Wireless Microphone" };
    mockSystem(system);
    render(<MicrophoneSelection value={undefined} onValueChange={vi.fn()} />);

    await waitFor(() => expect(screen.getByRole("combobox")).toHaveTextContent("Default (Wireless Microphone)"));

    system.systemDefault = "MacBook Pro Microphone";
    devicesChanged?.({ payload: system.devices });
    await waitFor(() => expect(screen.getByRole("combobox")).toHaveTextContent("Default (MacBook Pro Microphone)"));
  });

  it("shows the newest system default when an older lookup answers last", async () => {
    let answerFirst: (name: string) => void = () => {};
    let lookups = 0;
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_audio_devices") return ["Wireless Microphone", "MacBook Pro Microphone"];
      if (command === "get_current_audio_device") {
        lookups += 1;
        if (lookups === 1) return new Promise<string>((resolve) => (answerFirst = resolve));
        return "MacBook Pro Microphone";
      }
      return null;
    });
    render(<MicrophoneSelection value={undefined} onValueChange={vi.fn()} />);
    await waitFor(() => expect(lookups).toBe(1));

    devicesChanged?.({ payload: ["Wireless Microphone", "MacBook Pro Microphone"] });
    await waitFor(() => expect(screen.getByRole("combobox")).toHaveTextContent("Default (MacBook Pro Microphone)"));
    answerFirst("Wireless Microphone");
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(screen.getByRole("combobox")).toHaveTextContent("Default (MacBook Pro Microphone)");
  });

  it("keeps a chosen microphone while it is disconnected so it is used again when it returns", async () => {
    const system = { devices: ["MacBook Pro Microphone"], systemDefault: "MacBook Pro Microphone" };
    mockSystem(system);
    const onValueChange = vi.fn();
    render(<MicrophoneSelection value="AirPods Pro" onValueChange={onValueChange} />);

    await waitFor(() =>
      expect(screen.getByRole("combobox")).toHaveTextContent("AirPods Pro (not connected, using MacBook Pro Microphone)"),
    );

    system.devices = ["MacBook Pro Microphone", "AirPods Pro"];
    devicesChanged?.({ payload: system.devices });
    await waitFor(() => expect(screen.getByRole("combobox")).toHaveTextContent(/^AirPods Pro$/));
    expect(onValueChange).not.toHaveBeenCalled();
  });
});
