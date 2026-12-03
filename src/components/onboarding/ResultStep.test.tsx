import { render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ResultStep } from "./ResultStep";
import type { FirstDictation } from "./useFirstDictation";

const invokeMock = vi.fn((_command: string, _args?: unknown) => Promise.resolve(null));
vi.mock("@tauri-apps/api/core", () => ({ invoke: (command: string, args?: unknown) => invokeMock(command, args) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: () => Promise.resolve(() => undefined) }));

const result = (via: FirstDictation["via"]): FirstDictation => ({ heard: "so Friday at three", typed: "so Friday at three", polished: false, words: 4, via });
const show = (via: FirstDictation["via"], shortcutProven: boolean) =>
  render(
    <ResultStep result={result(via)} polishOn={false} shortcut="Ctrl + Space" shortcutProven={shortcutProven} onShortcutPressed={vi.fn()} onTryAgain={vi.fn()} onNext={vi.fn()} />,
  );

describe("ResultStep's shortcut line", () => {
  beforeEach(() => invokeMock.mockClear());

  it("never certifies a shortcut changed since the try it started", () => {
    show("shortcut", false);
    expect(screen.getByText("Your shortcut changed since this try. Press Ctrl + Space once now to check it.")).toBeInTheDocument();
    expect(screen.queryByText(/so it works/)).not.toBeInTheDocument();
  });

  it("takes the shortcut for as long as it is on screen", async () => {
    const { unmount } = show("click", true);
    expect(invokeMock).toHaveBeenCalledWith("arm_onboarding_try", { armed: true });
    expect(invokeMock).not.toHaveBeenCalledWith("arm_onboarding_try", { armed: false });
    unmount();
    await waitFor(() => expect(invokeMock).toHaveBeenLastCalledWith("arm_onboarding_try", { armed: false }));
  });
});
