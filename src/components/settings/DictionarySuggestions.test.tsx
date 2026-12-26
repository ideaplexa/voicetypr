import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() } }));

import { DictionarySuggestions } from "@/components/settings/DictionarySuggestions";
import { useDictionarySuggestions, type DictionarySuggestion } from "@/state/dictionarySuggestions";
import { useWritingSettings } from "@/state/writingSettings";
import { defaultWritingSettings } from "@/types/writing";

const suggestion: DictionarySuggestion = {
  id: "s1",
  heard: "voice typer",
  word: "Voicetypr",
  status: "pending",
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((promiseResolve, promiseReject) => {
    resolve = promiseResolve;
    reject = promiseReject;
  });
  return { promise, resolve, reject };
}

beforeEach(() => {
  vi.clearAllMocks();
  useWritingSettings.setState({ settings: defaultWritingSettings, loaded: false });
  useDictionarySuggestions.setState({ suggestions: [suggestion], busy: new Set<string>() });
});

it("disables the row's actions while accept is in flight and re-enables them after failure", async () => {
  const status = deferred<undefined>();
  vi.mocked(invoke).mockImplementation(async (command) => {
    if (command === "get_writing_settings") return defaultWritingSettings;
    if (command === "set_dictionary_suggestion_status") return status.promise;
    return undefined;
  });
  render(<DictionarySuggestions />);
  const add = screen.getByRole("button", { name: "Add Voicetypr to Dictionary" });
  const dismiss = screen.getByRole("button", { name: "Dismiss Voicetypr" });

  fireEvent.click(add);

  expect(add).toBeDisabled();
  expect(dismiss).toBeDisabled();
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("set_dictionary_suggestion_status", {
    id: "s1",
    status: "accepted",
  }));

  status.reject(new Error("unavailable"));
  await waitFor(() => expect(add).not.toBeDisabled());
  expect(dismiss).not.toBeDisabled();
  expect(useDictionarySuggestions.getState().busy.has("s1")).toBe(false);
});
