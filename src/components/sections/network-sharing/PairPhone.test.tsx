import { fireEvent, render, screen } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { expect, it, vi } from "vitest";
import { PairPhone } from "./PairPhone";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

it("only requests a fresh credential on reveal and removes the inline QR on hide", async () => {
  const uri = "voicetypr://pair?d=private";
  vi.mocked(invoke).mockResolvedValue(uri);
  const { container } = render(<PairPhone syncEnabled />);
  expect(invoke).not.toHaveBeenCalled();
  expect(screen.getByText(/contains your sharing password/)).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Pair phone" }));
  expect((await screen.findByRole("img")).tagName).toBe("svg");
  expect(invoke).toHaveBeenCalledWith("plugin:mobile-pairing|get_remote_pairing_qr_payload");
  expect(container.innerHTML).not.toContain(uri);
  fireEvent.click(screen.getByRole("button", { name: "Hide" }));
  expect(screen.queryByRole("img")).toBeNull();
  vi.mocked(invoke).mockRejectedValueOnce(new Error(uri));
  fireEvent.click(screen.getByRole("button", { name: "Pair phone" }));
  expect(await screen.findByRole("alert")).not.toHaveTextContent(uri);
  expect(invoke).toHaveBeenCalledTimes(2);
});
