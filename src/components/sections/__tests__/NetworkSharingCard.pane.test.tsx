import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactNode } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { NetworkSharingCard } from "../NetworkSharingCard";
import { SettingsProvider } from "@/contexts/SettingsContext";

const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => undefined),
}));
vi.mock("sonner", () => ({
  toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() },
}));

function renderWithProviders(ui: React.ReactElement) {
  return render(ui, {
    wrapper: ({ children }: { children: ReactNode }) => (
      <SettingsProvider>{children}</SettingsProvider>
    ),
  });
}

describe("NetworkSharingCard settings pane", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockInvoke.mockImplementation((command: string) => {
      if (command === "get_settings") return Promise.resolve({ current_model: "large-v3-turbo" });
      if (command === "get_sharing_status")
        return Promise.resolve({
          enabled: true,
          port: 47842,
          model_name: "large-v3-turbo",
          server_name: "My-PC",
          active_connections: 1,
          password_configured: true,
          can_pair: true,
          binding_results: [
            { ip: "192.168.1.20", success: true, error: null, interface_name: "Wi-Fi" },
          ],
          allow_model_control: false,
          allow_remote_paste: false,
        });
      if (command === "get_local_ips") return Promise.resolve([]);
      if (command === "get_model_status")
        return Promise.resolve({
          models: [
            {
              name: "large-v3-turbo",
              display_name: "Large v3 Turbo",
              downloaded: true,
              engine: "whisper",
              kind: "local",
            },
          ],
        });
      if (command === "get_active_remote_server") return Promise.resolve(null);
      if (command === "get_firewall_status")
        return Promise.resolve({ may_be_blocked: false, firewall_enabled: false, app_allowed: true });
      return Promise.resolve(null);
    });
  });

  it("keeps advanced connection details collapsed by default and expands them inline", async () => {
    renderWithProviders(<NetworkSharingCard pane />);

    const details = await screen.findByRole("button", { name: "Connection details" });
    expect(screen.getByRole("button", { name: "Pair phone" })).toBeInTheDocument();
    expect(mockInvoke).not.toHaveBeenCalledWith("plugin:mobile-pairing|get_remote_pairing_qr_payload");
    expect(screen.getByText("Only share on a network you trust")).toBeInTheDocument();
    expect(screen.getByText("Needed to connect.")).toBeInTheDocument();
    expect(
      screen.getByText("On the other computer, open Transcription, then Another computer."),
    ).toBeInTheDocument();
    expect(screen.queryByLabelText("Port")).not.toBeInTheDocument();
    expect(screen.queryByText("Firewall")).not.toBeInTheDocument();
    expect(screen.queryByText("Allow model changes")).not.toBeInTheDocument();
    expect(screen.queryByText("Allow paste at cursor")).not.toBeInTheDocument();

    await userEvent.click(details);
    expect(await screen.findByLabelText("Port")).toBeInTheDocument();
    expect(screen.getByText("Network addresses")).toBeInTheDocument();
    expect(screen.getByText("Firewall")).toBeInTheDocument();
    expect(screen.getByText("Allow model changes")).toBeInTheDocument();
    expect(screen.getByText("Allow paste at cursor")).toBeInTheDocument();
  });

  it.each([false, true])("hides pairing when the password is unusable (configured %s)", async (configured) => {
    const base = mockInvoke.getMockImplementation() as (command: string) => Promise<object>;
    mockInvoke.mockImplementation(async (command: string) => {
      const result = await base(command);
      return command === "get_sharing_status" ? { ...result, password_configured: configured, can_pair: false } : result;
    });
    renderWithProviders(<NetworkSharingCard pane />);
    await screen.findByText("Only share on a network you trust");
    expect(screen.queryByRole("button", { name: "Pair phone" })).toBeNull();
  });

  describe("before sharing starts", () => {
    const off = {
      enabled: false,
      port: null,
      model_name: null,
      server_name: null,
      active_connections: 0,
      password_configured: false,
      binding_results: [],
      allow_model_control: false,
      allow_remote_paste: false,
    };

    function sharingOff(overrides: Partial<typeof off> = {}) {
      const base = mockInvoke.getMockImplementation() as (command: string) => Promise<unknown>;
      mockInvoke.mockImplementation((command: string) =>
        command === "get_sharing_status" ? Promise.resolve({ ...off, ...overrides }) : base(command),
      );
    }

    const start = async () => {
      const toggle = await screen.findByRole("switch", { name: /network sharing|share/i });
      await waitFor(() => expect(toggle).not.toHaveAttribute("aria-disabled", "true"));
      await userEvent.click(toggle);
    };

    it("shows a password first and starts with exactly that one", async () => {
      sharingOff();
      renderWithProviders(<NetworkSharingCard pane />);
      const password = (await screen.findByLabelText<HTMLInputElement>("Password")).value;
      expect(password.length).toBeGreaterThanOrEqual(8);
      await start();
      await waitFor(() =>
        expect(mockInvoke).toHaveBeenCalledWith(
          "start_sharing",
          expect.objectContaining({ password, preservePassword: false }),
        ),
      );
    });

    it("starts without a password only after No password is turned on", async () => {
      sharingOff();
      renderWithProviders(<NetworkSharingCard pane />);
      const optOut = await screen.findByRole("switch", { name: "No password" });
      expect(optOut).not.toBeChecked();
      await userEvent.click(optOut);
      await start();
      await waitFor(() =>
        expect(mockInvoke).toHaveBeenCalledWith("start_sharing", expect.objectContaining({ password: null })),
      );
    });

    it("keeps a password saved earlier instead of replacing it", async () => {
      sharingOff({ password_configured: true });
      renderWithProviders(<NetworkSharingCard pane />);
      expect(await screen.findByText(/Your saved password will be used/)).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Pair phone" })).toBeNull();
      await start();
      await waitFor(() =>
        expect(mockInvoke).toHaveBeenCalledWith(
          "start_sharing",
          expect.objectContaining({ password: null, preservePassword: true }),
        ),
      );
    });
  });

  it("shows the firewall next to the address when it may block connections", async () => {
    const base = mockInvoke.getMockImplementation() as (command: string) => Promise<unknown>;
    mockInvoke.mockImplementation((command: string) =>
      command === "get_firewall_status"
        ? Promise.resolve({ may_be_blocked: true, firewall_enabled: true, app_allowed: false })
        : base(command),
    );
    renderWithProviders(<NetworkSharingCard pane />);
    expect(await screen.findByText("Firewall may block connections")).toBeVisible();
    expect(screen.getByRole("button", { name: "Connection details" })).toHaveAttribute("aria-expanded", "false");
  });
});
