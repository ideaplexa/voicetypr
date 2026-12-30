import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { invoke } from "@tauri-apps/api/core";
import { ask } from "@tauri-apps/plugin-dialog";
import { toast } from "sonner";
import { expect, it, vi } from "vitest";
import { SettingsProvider } from "@/contexts/SettingsContext";
import { StorageCleanupCard } from "./StorageCleanupCard";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ ask: vi.fn(async () => true) }));
vi.mock("@/hooks/useTauriEvent", () => ({ useTauriEvent: vi.fn() }));
vi.mock("sonner", () => ({ toast: { error: vi.fn(), success: vi.fn(), dismiss: vi.fn() } }));

it("does not let another retention choice race an unconfirmed save", async () => {
  const user = userEvent.setup();
  let finish!: () => void;
  vi.mocked(invoke).mockImplementation(async (command) => {
    if (command === "get_settings") return { transcription_cleanup_days: null };
    if (command === "save_settings") {
      return new Promise<void>((resolve) => {
        finish = resolve;
      });
    }
  });
  const view = render(
    <SettingsProvider>
      <StorageCleanupCard pane />
    </SettingsProvider>,
  );
  const control = await screen.findByRole("combobox", { name: "Transcript history cleanup" });
  await user.click(control);
  await user.click(await screen.findByRole("option", { name: "7 days" }));
  expect(control).toHaveTextContent("Keep forever");
  expect(control).toBeDisabled();
  view.rerender(
    <SettingsProvider>
      <StorageCleanupCard key="reopened" pane />
    </SettingsProvider>,
  );
  const reopened = screen.getByRole("combobox", { name: "Transcript history cleanup" });
  expect(reopened).toBeDisabled();
  await act(async () => finish());
  expect(reopened).toBeEnabled();
  expect(reopened).toHaveTextContent("7 days");
});

it.each([
  ["Save recording audio", "Only failed", "Don't save", "audio"],
  ["Transcript history cleanup", "Keep forever", "7 days", "history"],
])(
  "reports a refused %s change and clears its warning after retry",
  async (label, before, after, field) => {
    const user = userEvent.setup();
    let refuse = true;
    vi.clearAllMocks();
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_settings") {
        return {
          save_recordings: false,
          save_failed_recordings: true,
          transcription_cleanup_days: null,
        };
      }
      if (command === "save_settings" && refuse) throw new Error("private storage detail");
    });
    render(
      <SettingsProvider>
        <StorageCleanupCard pane />
      </SettingsProvider>,
    );
    const control = await screen.findByRole("combobox", { name: label });
    const choose = async () => {
      await user.click(control);
      await user.click(await screen.findByRole("option", { name: after }));
    };
    expect(control).toHaveTextContent(before);
    await choose();
    expect(control).toHaveTextContent(before);
    expect(toast.success).not.toHaveBeenCalled();
    expect(toast.error).toHaveBeenCalledWith(
      expect.stringMatching(new RegExp(`couldn.t save.*${field}.*try again`, "i")),
      { id: `retention-${field}`, duration: Infinity },
    );

    refuse = false;
    await choose();
    await waitFor(() => expect(control).toHaveTextContent(after));
    expect(toast.dismiss).toHaveBeenCalledWith(`retention-${field}`);
  },
);

it.each([
  { from: 30, to: "7 days", asks: true },
  { from: null, to: "90 days", asks: true },
  { from: 7, to: "30 days", asks: false },
  { from: 7, to: "Keep forever", asks: false },
])("asks before history is kept for less time ($from → $to)", async ({ from, to, asks }) => {
  const user = userEvent.setup();
  vi.clearAllMocks();
  vi.mocked(ask).mockResolvedValue(false);
  vi.mocked(invoke).mockImplementation(async (command) =>
    command === "get_settings" ? { transcription_cleanup_days: from } : undefined,
  );
  render(
    <SettingsProvider>
      <StorageCleanupCard pane />
    </SettingsProvider>,
  );
  const control = await screen.findByRole("combobox", { name: "Transcript history cleanup" });
  const before = control.textContent;
  await user.click(control);
  await user.click(await screen.findByRole("option", { name: to }));
  if (!asks) {
    await waitFor(() => expect(control).toHaveTextContent(to));
    expect(ask).not.toHaveBeenCalled();
    return;
  }
  await waitFor(() => expect(ask).toHaveBeenCalledOnce());
  expect(control.textContent).toBe(before);
  expect(invoke).not.toHaveBeenCalledWith("save_settings", expect.anything());
});
