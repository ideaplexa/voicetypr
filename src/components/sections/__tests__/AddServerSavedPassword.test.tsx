import { invoke } from "@tauri-apps/api/core";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, it, vi } from "vitest";
import { AddServerModal } from "../AddServerModal";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => undefined) }));
vi.mock("sonner", () => ({ toast: { error: vi.fn(), success: vi.fn() } }));

it("removes a saved password only when asked, and lets the choice be taken back", async () => {
  const user = userEvent.setup();
  const editServer = {
    id: "office",
    host: "192.168.1.100",
    port: 47842,
    password: null,
    has_password: true,
    name: "Office Mac",
    created_at: 1234567890,
  };
  render(<AddServerModal open onOpenChange={vi.fn()} onServerAdded={vi.fn()} editServer={editServer} />);

  await user.click(await screen.findByRole("button", { name: "Remove saved password" }));
  expect(screen.getByRole("status")).toHaveTextContent("will be removed when you save");
  await user.click(screen.getByRole("button", { name: "Keep saved password" }));
  await user.click(screen.getByRole("button", { name: "Remove saved password" }));
  vi.mocked(invoke).mockResolvedValueOnce("a".repeat(64)); // the server's fingerprint
  await user.click(screen.getByRole("button", { name: "Save Changes" }));
  await user.click(await screen.findByRole("button", { name: "Trust" }));

  await waitFor(() =>
    expect(invoke).toHaveBeenCalledWith(
      "update_remote_server",
      expect.objectContaining({ password: null, preservePassword: false }),
    ),
  );
});
