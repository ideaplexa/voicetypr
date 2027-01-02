import { render, screen, waitFor, fireEvent, act } from "@testing-library/react";
import { ask } from "@tauri-apps/plugin-dialog";
import userEvent from "@testing-library/user-event";
import { describe, it, expect, vi, beforeEach } from "vitest";

// Mock Tauri invoke
const mockInvoke = vi.fn();
vi.mock("@tauri-apps/plugin-dialog", () => ({ ask: vi.fn(async () => true) }));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

const mockToastSuccess = vi.fn();
const mockToastError = vi.fn();
vi.mock("sonner", () => ({
  toast: {
    success: (...args: unknown[]) => mockToastSuccess(...args),
    error: (...args: unknown[]) => mockToastError(...args),
  },
}));

import { RemoteServerCard, SavedConnection, StatusResponse } from "./RemoteServerCard";

// Test data factory
function createMockServer(overrides: Partial<SavedConnection> = {}): SavedConnection {
  return {
    id: "server-1",
    host: "192.168.1.100",
    port: 47842,
    password: null,
    name: null,
    created_at: Date.now(),
    model: "large-v3-turbo",
    status: "Online",
    ...overrides,
  };
}

function createMockRemoteControl(overrides: Record<string, unknown> = {}) {
  return {
    current: {
      id: "large-v3-turbo",
      display_name: "Large V3 Turbo",
      engine: "whisper",
    },
    available: [
      {
        id: "large-v3-turbo",
        display_name: "Large V3 Turbo",
        engine: "whisper",
      },
      {
        id: "base.en",
        display_name: "Base English",
        engine: "whisper",
      },
    ],
    ...overrides,
  };
}

function createMockStatusResponse(overrides: Partial<StatusResponse> = {}): StatusResponse {
  return {
    status: "ok",
    version: "1.0.0",
    model: "large-v3-turbo",
    name: "Test Server",
    machine_id: "remote-machine-123",
    ...overrides,
  };
}

async function chooseFromMenu(item: string) {
  const user = userEvent.setup();
  await user.click(screen.getByRole("button", { name: / options$/ }));
  await user.click(await screen.findByRole("menuitem", { name: item }));
}

describe("RemoteServerCard", () => {
  const mockOnSelect = vi.fn();
  const mockOnRemove = vi.fn();
  const mockOnEdit = vi.fn();
  const mockOnDeselect = vi.fn();

  beforeEach(() => {
    vi.clearAllMocks();

    // Default: server is online
    mockInvoke.mockImplementation((command: string) => {
      if (command === "get_local_machine_id") {
        return Promise.resolve("local-machine-456");
      }
      if (command === "test_remote_server") {
        return Promise.resolve(createMockStatusResponse());
      }
      if (command === "get_remote_transcription_control") {
        return Promise.resolve(createMockRemoteControl());
      }
      return Promise.reject(new Error(`Unknown command: ${command}`));
    });
  });

  // ============================================================================
  // Basic Rendering Tests
  // ============================================================================

  describe("basic rendering", () => {
    it("renders server display name when no custom name is set", async () => {
      const server = createMockServer({ name: null });

      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={false}
            onSelect={mockOnSelect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      // The host:port should be shown as the display name
      expect(screen.getByText("192.168.1.100:47842")).toBeInTheDocument();
    });

    it("renders custom server name when set", async () => {
      const server = createMockServer({ name: "My Home Server" });

      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={false}
            onSelect={mockOnSelect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      expect(screen.getByText("My Home Server")).toBeInTheDocument();
    });

    it("keeps Edit and Remove in the row menu, and hides the address of a named computer", async () => {
      const server = createMockServer({ name: "Desk" });
      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={false}
            onSelect={mockOnSelect}
            onDeselect={mockOnDeselect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      expect(screen.queryByText(/192\.168\.1\.100/)).not.toBeInTheDocument();
      await userEvent.click(screen.getByRole("button", { name: "Desk options" }));
      expect(await screen.findByRole("menuitem", { name: "Edit" })).toBeInTheDocument();
      expect(screen.getByRole("menuitem", { name: "Remove" })).toBeInTheDocument();
      expect(screen.queryByRole("menuitem", { name: "Stop using" })).not.toBeInTheDocument();
    });
  });

  // ============================================================================
  // Status Display Tests
  // ============================================================================

  describe("status display", () => {
    it("shows Online status when server responds successfully", async () => {
      const server = createMockServer();

      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={false}
            onSelect={mockOnSelect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      await waitFor(() => {
        expect(screen.getByText("Online")).toBeInTheDocument();
      });
    });

    it("shows model name when server is online", async () => {
      const server = createMockServer();

      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={false}
            onSelect={mockOnSelect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      await waitFor(() => {
        // Model is displayed with a bullet prefix and user-facing display name.
        expect(screen.getByText(/Large v3 Turbo/)).toBeInTheDocument();
      });
    });

    it("shows Offline status when server fails to respond", async () => {
      const server = createMockServer({ status: "Offline" });

      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={false}
            onSelect={mockOnSelect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      await waitFor(() => {
        expect(screen.getByText("Offline")).toBeInTheDocument();
      });
    });

    it("shows Password incorrect status when authentication fails", async () => {
      const server = createMockServer({ status: "AuthFailed" });

      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={false}
            onSelect={mockOnSelect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      await waitFor(() => {
        expect(screen.getByText("Password incorrect")).toBeInTheDocument();
      });
    });

    it("says so when the saved connection is this computer", async () => {
      const server = createMockServer({ status: "SelfConnection" });
      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={false}
            onSelect={mockOnSelect}
            onDeselect={mockOnDeselect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      expect(screen.getByText("This is the computer you're using")).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /^Use/ })).not.toBeInTheDocument();
    });
  });

  // ============================================================================
  // Active State Tests
  // ============================================================================

  describe("active state", () => {
    it("shows one In use state for the computer in use", async () => {
      const server = createMockServer();
      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={true}
            onSelect={mockOnSelect}
            onDeselect={mockOnDeselect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      expect(screen.getByText("In use")).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /^Use/ })).not.toBeInTheDocument();
    });

    it("keeps In use beside Offline when the computer in use drops", async () => {
      const server = createMockServer({ status: "Offline" });
      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={true}
            onSelect={mockOnSelect}
            onDeselect={mockOnDeselect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      expect(screen.getByText("In use")).toBeInTheDocument();
      expect(screen.getByText("Offline")).toHaveClass("text-warn");
    });

    it("does not claim In use or offer a model choice for other computers", async () => {
      const server = createMockServer();
      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={false}
            onSelect={mockOnSelect}
            onDeselect={mockOnDeselect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      expect(screen.queryByText("In use")).not.toBeInTheDocument();
      expect(screen.queryByRole("combobox")).not.toBeInTheDocument();
      expect(mockInvoke).not.toHaveBeenCalledWith("get_remote_transcription_control", expect.anything());
    });
  });

  describe("interactions", () => {
    it("calls onSelect when pressing Use while server is online", async () => {
      const server = createMockServer();

      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={false}
            onSelect={mockOnSelect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      await waitFor(() => {
        expect(screen.getByText("Online")).toBeInTheDocument();
      });

      const use = screen.getByRole("button", { name: "Use: 192.168.1.100:47842" });
      await act(async () => {
        fireEvent.click(use);
      });

      expect(mockOnSelect).toHaveBeenCalledWith("server-1");
    });

    it("still calls onSelect when pressing Use while server is offline", async () => {
      const server = createMockServer({ status: "Offline" });

      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={false}
            onSelect={mockOnSelect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      await waitFor(() => {
        expect(screen.getByText("Offline")).toBeInTheDocument();
      });

      const use = screen.getByRole("button", { name: "Use: 192.168.1.100:47842" });
      await act(async () => {
        fireEvent.click(use);
      });

      expect(mockOnSelect).toHaveBeenCalledWith("server-1");
    });

    it("keeps a computer with a wrong password or changed identity selectable from the menu", async () => {
      const server = createMockServer({ status: "IdentityChanged" });
      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={false}
            onSelect={mockOnSelect}
            onDeselect={mockOnDeselect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      expect(screen.getByRole("button", { name: "Verify 192.168.1.100:47842" })).toBeInTheDocument();
      await chooseFromMenu("Use");
      expect(mockOnSelect).toHaveBeenCalledWith("server-1");
    });

    it("stops using the computer only from the menu", async () => {
      const server = createMockServer();
      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={true}
            onSelect={mockOnSelect}
            onDeselect={mockOnDeselect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      await chooseFromMenu("Stop using");
      expect(mockOnDeselect).toHaveBeenCalledTimes(1);
      expect(mockOnSelect).not.toHaveBeenCalled();
    });

    it("edits from the menu without selecting", async () => {
      const server = createMockServer();
      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={false}
            onSelect={mockOnSelect}
            onDeselect={mockOnDeselect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      await chooseFromMenu("Edit");
      expect(mockOnEdit).toHaveBeenCalledWith(server);
      expect(mockOnSelect).not.toHaveBeenCalled();
    });

    it("asks before removing, and keeps the computer when declined", async () => {
      const server = createMockServer();
      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={false}
            onSelect={mockOnSelect}
            onDeselect={mockOnDeselect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      vi.mocked(ask).mockResolvedValueOnce(false);
      await chooseFromMenu("Remove");
      expect(mockOnRemove).not.toHaveBeenCalled();

      await chooseFromMenu("Remove");
      expect(mockOnRemove).toHaveBeenCalledWith("server-1");
      expect(mockOnSelect).not.toHaveBeenCalled();
    });


  });

  // ============================================================================
  // Edge Cases
  // ============================================================================

  describe("edge cases", () => {
    it("handles different port numbers correctly", async () => {
      const server = createMockServer({ host: "10.0.0.5", port: 8080 });

      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={false}
            onSelect={mockOnSelect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      expect(screen.getByText("10.0.0.5:8080")).toBeInTheDocument();
    });

    it("handles server with password", async () => {
      const server = createMockServer({ password: "secret123" });

      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={false}
            onSelect={mockOnSelect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      await waitFor(() => {
        expect(screen.getByText("Online")).toBeInTheDocument();
      });
    });
  });

  it("marks the remote model with its maker, and adds the address when names collide", async () => {
    await act(async () => {
      render(
        <RemoteServerCard
          server={createMockServer({ name: "Desk", model: "parakeet-ultra" })}
          isActive={false}
          showAddress
          onSelect={mockOnSelect}
          onRemove={mockOnRemove}
          onEdit={mockOnEdit}
        />,
      );
    });

    expect(document.querySelector('[data-brand="provider-moondream"]')).toBeInTheDocument();
    expect(screen.getByText("192.168.1.100:47842")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Use: Desk (192.168.1.100:47842)" })).toBeInTheDocument();
  });

  // ============================================================================
  // Remote transcription model control
  // ============================================================================

  describe("remote transcription model control", () => {
    const mockOnServerUpdated = vi.fn();

    beforeEach(() => {
      mockOnServerUpdated.mockReset();
      mockToastSuccess.mockReset();
      mockToastError.mockReset();
      Element.prototype.scrollIntoView = vi.fn();
    });

    it("loads and shows host shared transcription model control for online servers", async () => {
      mockInvoke.mockImplementation((command: string) => {
        if (command === "get_remote_transcription_control") {
          return Promise.resolve(createMockRemoteControl());
        }
        return Promise.reject(new Error(`Unknown command: ${command}`));
      });

      const server = createMockServer();

      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={true}
            onSelect={mockOnSelect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
            onServerUpdated={mockOnServerUpdated}
          />,
        );
      });

      await waitFor(() => {
        expect(mockInvoke).toHaveBeenCalledWith("get_remote_transcription_control", {
          serverId: server.id,
        });
      });

      expect(screen.getByText("Model on 192.168.1.100:47842")).toBeInTheDocument();
      expect(
        screen.getByText("Changes the model 192.168.1.100:47842 shares."),
      ).toBeInTheDocument();
      expect(
        screen.getByRole("combobox", { name: "Model on 192.168.1.100:47842" }),
      ).toBeInTheDocument();
    });

    it("shows locked message when remote control requires a password", async () => {
      mockInvoke.mockImplementation((command: string) => {
        if (command === "get_remote_transcription_control") {
          return Promise.reject(
            new Error("Remote model control requires a sharing password on the server."),
          );
        }
        return Promise.reject(new Error(`Unknown command: ${command}`));
      });

      const server = createMockServer();

      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={true}
            onSelect={mockOnSelect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      await waitFor(() => {
        expect(
          screen.getByText(
            "Add a sharing password on the host so only trusted devices can change the shared model.",
          ),
        ).toBeInTheDocument();
      });
    });

    it("shows quiet unavailable copy when host disabled remote model control", async () => {
      mockInvoke.mockImplementation((command: string) => {
        if (command === "get_remote_transcription_control") {
          return Promise.reject(new Error("Remote model control is disabled on this device."));
        }
        return Promise.reject(new Error(`Unknown command: ${command}`));
      });

      const server = createMockServer();

      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={true}
            onSelect={mockOnSelect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      await waitFor(() => {
        expect(
          screen.getByText("The host has not enabled remote model changes."),
        ).toBeInTheDocument();
      });
    });

    it("shows unsupported locked message without breaking the card", async () => {
      mockInvoke.mockImplementation((command: string) => {
        if (command === "get_remote_transcription_control") {
          return Promise.reject(new Error("Server error: 404 Not Found"));
        }
        return Promise.reject(new Error(`Unknown command: ${command}`));
      });

      const server = createMockServer();

      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={true}
            onSelect={mockOnSelect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      await waitFor(() => {
        expect(screen.getByText("Online")).toBeInTheDocument();
        expect(
          screen.getByText("Remote model changes are not available for this connection."),
        ).toBeInTheDocument();
      });
    });

    it("shows offline once and does not fetch the model choice", async () => {
      const server = createMockServer({ status: "Offline" });
      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={true}
            onSelect={mockOnSelect}
            onDeselect={mockOnDeselect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      expect(screen.getAllByText(/offline/i)).toHaveLength(1);
      expect(mockInvoke).not.toHaveBeenCalledWith("get_remote_transcription_control", expect.anything());
    });

    it("updates remote shared model and refreshes server state", async () => {
      mockInvoke.mockImplementation((command: string) => {
        if (command === "get_remote_transcription_control") {
          return Promise.resolve(createMockRemoteControl());
        }
        if (command === "update_remote_transcription_control") {
          return Promise.resolve(
            createMockRemoteControl({
              current: {
                id: "base.en",
                display_name: "Base English",
                engine: "whisper",
              },
            }),
          );
        }
        return Promise.reject(new Error(`Unknown command: ${command}`));
      });

      const server = createMockServer();

      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={true}
            onSelect={mockOnSelect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
            onServerUpdated={mockOnServerUpdated}
          />,
        );
      });

      await waitFor(() => {
        expect(
          screen.getByRole("combobox", { name: "Model on 192.168.1.100:47842" }),
        ).toBeInTheDocument();
      });

      const select = screen.getByRole("combobox", {
        name: "Model on 192.168.1.100:47842",
      });

      const user = userEvent.setup();
      await user.click(select);

      const nextModel = await screen.findByRole("option", { name: "Base English" });
      // The popup ignores the pointer until it has been positioned.
      await waitFor(() => expect(nextModel.closest('[style*="pointer-events: none"]')).toBeNull());
      await user.click(nextModel);

      await waitFor(() => {
        expect(mockInvoke).toHaveBeenCalledWith("update_remote_transcription_control", {
          serverId: server.id,
          currentModel: "base.en",
          currentModelEngine: "whisper",
        });
      });

      expect(mockToastSuccess).toHaveBeenCalled();
      expect(mockOnServerUpdated).toHaveBeenCalled();
    });

    it("shows a wrong password once, with one action to fix it", async () => {
      const server = createMockServer({ status: "AuthFailed" });
      await act(async () => {
        render(
          <RemoteServerCard
            server={server}
            isActive={false}
            onSelect={mockOnSelect}
            onDeselect={mockOnDeselect}
            onRemove={mockOnRemove}
            onEdit={mockOnEdit}
          />,
        );
      });

      expect(screen.getAllByText(/Password incorrect/)).toHaveLength(1);
      fireEvent.click(screen.getByText("Edit password"));
      expect(mockOnEdit).toHaveBeenCalledWith(server);
    });
  });
});
