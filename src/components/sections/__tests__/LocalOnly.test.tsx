import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { invoke } from "@tauri-apps/api/core";
import { ask } from "@tauri-apps/plugin-dialog";
import { toast } from "sonner";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { EnterprisePolicySummary } from "@/types";
import { LocalOnlyCard } from "../LocalOnlyCard";
import { TelemetrySection } from "../TelemetrySection";
import { RemoteServersBlock } from "../models/RemoteServersBlock";
import { CloudProvidersPanel } from "../models/CloudProvidersBlock";
import { SharingStatusHeader } from "../network-sharing/SharingStatusHeader";
import { CloudProviderRow } from "@/components/polish/CloudProviderRow";
import { AgentProviderRow } from "@/components/polish/AgentProviderRow";
import { Sidebar } from "@/components/Sidebar";
import { SidebarProvider } from "@/components/ui/sidebar";
import { TooltipProvider } from "@/components/ui/tooltip";
import type { ProviderRowProps, ProviderRowViewModel } from "@/components/polish/providerRowShared";

const app = vi.hoisted(() => ({
  settings: {} as Record<string, unknown>,
  updateSettings: vi.fn(),
  refreshSettings: vi.fn(),
}));

vi.mock("sonner", () => ({ toast: { error: vi.fn(), success: vi.fn(), info: vi.fn() } }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({
    settings: app.settings,
    updateSettings: app.updateSettings,
    refreshSettings: app.refreshSettings,
  }),
}));
vi.mock("@/contexts/LicenseContext", () => ({
  useLicense: () => ({ status: { status: "licensed", trial_days_left: null }, isLoading: false }),
}));
vi.mock("@tauri-apps/api/app", () => ({ getVersion: vi.fn().mockResolvedValue("2.5.0") }));

const policy = (values: Partial<EnterprisePolicySummary> = {}): EnterprisePolicySummary => ({
  managed: false,
  local_only: false,
  local_only_enforced: false,
  disable_cloud_stt: false,
  disable_cloud_polish: false,
  disable_sync: false,
  disable_telemetry: false,
  disable_auto_update: false,
  disable_network_sharing: false,
  offline_license: false,
  ...values,
});

let current = policy();
let remote: string | null = null;
let downloaded = true;
let installed: string[] = [];
/** What the backend's language table answers, best first. */
let compatible: string[] = [];
let disconnectFails = false;

beforeEach(() => {
  current = policy();
  remote = null;
  downloaded = true;
  installed = ["base.en"];
  compatible = ["base.en"];
  disconnectFails = false;
  app.refreshSettings.mockReset().mockResolvedValue(undefined);
  app.settings = { current_model: "soniox", current_model_engine: "soniox", speech_language: "en" };
  app.updateSettings.mockReset().mockResolvedValue(undefined);
  vi.mocked(ask).mockReset().mockResolvedValue(true);
  vi.mocked(invoke).mockReset();
  vi.mocked(invoke).mockImplementation(async (command) => {
    if (command === "get_enterprise_policy") return current;
    if (command === "get_active_remote_server") return remote;
    if (command === "get_telemetry_status") return { enabled: true, available: true };
    if (command === "get_model_status") {
      return {
        models: [
          ...installed.map((name) => ({ name, engine: "whisper", kind: "local", downloaded, accuracy_score: 5, requires_setup: false })),
          { name: "soniox", engine: "soniox", kind: "cloud", downloaded: true, accuracy_score: 10, requires_setup: false },
        ],
      };
    }
    if (command === "get_language_status") return { local_compatible: downloaded ? compatible : [] };
    if (command === "set_active_remote_server") {
      if (disconnectFails) throw new Error("nope");
      remote = null;
    }
    return undefined;
  });
});

const toggle = () => screen.getByRole("switch", { name: /^Local-only/ });

describe("LocalOnlyCard", () => {
  it("turns on directly when the source is already on this computer", async () => {
    app.settings = { current_model: "base.en", current_model_engine: "whisper" };
    render(<LocalOnlyCard />);
    await userEvent.click(toggle());
    await waitFor(() => expect(app.updateSettings).toHaveBeenCalledWith({ local_only_mode: true }));
    expect(ask).not.toHaveBeenCalled();
  });

  it("asks before moving a cloud source to a downloaded model", async () => {
    render(<LocalOnlyCard />);
    await userEvent.click(toggle());
    await waitFor(() =>
      expect(app.updateSettings).toHaveBeenCalledWith({
        local_only_mode: true,
        current_model: "base.en",
        current_model_engine: "whisper",
      }),
    );
    expect(ask).toHaveBeenCalledTimes(1);
  });

  it("changes nothing when the user declines", async () => {
    vi.mocked(ask).mockResolvedValue(false);
    remote = "desk";
    render(<LocalOnlyCard />);
    await userEvent.click(toggle());
    await waitFor(() => expect(ask).toHaveBeenCalled());
    expect(app.updateSettings).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalledWith("set_active_remote_server", expect.anything());
  });

  it("stops using another computer, and keeps the model when none is downloaded", async () => {
    remote = "desk";
    downloaded = false;
    render(<LocalOnlyCard />);
    await userEvent.click(toggle());
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("set_active_remote_server", { serverId: null }),
    );
    expect(app.updateSettings).toHaveBeenCalledWith({ local_only_mode: true });
  });

  it("skips an incompatible previous model for one that speaks the language", async () => {
    app.settings = { current_model: "base.en", current_model_engine: "whisper", speech_language: "de" };
    remote = "desk";
    installed = ["base.en", "large-v3-turbo"];
    compatible = ["large-v3-turbo"];
    render(<LocalOnlyCard />);
    await userEvent.click(toggle());
    await waitFor(() =>
      expect(app.updateSettings).toHaveBeenCalledWith({
        local_only_mode: true,
        current_model: "large-v3-turbo",
        current_model_engine: "whisper",
      }),
    );
  });

  it("offers a download instead of selecting a model that can't do the language", async () => {
    app.settings = { current_model: "soniox", current_model_engine: "soniox", speech_language: "de" };
    compatible = [];
    render(<LocalOnlyCard />);
    await userEvent.click(toggle());
    await waitFor(() => expect(app.updateSettings).toHaveBeenCalledWith({ local_only_mode: true }));
    expect(ask).toHaveBeenCalledWith(expect.stringContaining("can transcribe German"), expect.anything());
  });

  it("keeps Local-only on and offers a retry when disconnecting the computer fails", async () => {
    app.settings = { current_model: "base.en", current_model_engine: "whisper", speech_language: "en" };
    app.updateSettings.mockImplementation(async (patch) => {
      app.settings = { ...app.settings, ...patch };
    });
    remote = "desk";
    disconnectFails = true;
    render(<LocalOnlyCard />);
    await userEvent.click(toggle());
    const retry = await screen.findByRole("button", { name: "Retry" });
    expect(toast.error).toHaveBeenCalledWith(
      "Local-only is on, but Voicetypr couldn't disconnect the other computer.",
    );
    expect(app.updateSettings).not.toHaveBeenCalledWith({ local_only_mode: false });
    expect(app.refreshSettings).toHaveBeenCalled();
    expect(toggle()).toBeChecked();

    disconnectFails = false;
    await userEvent.click(retry);
    await waitFor(() => expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument());
    expect(remote).toBeNull();
  });

  it("locks the switch when the organization requires Local-only", async () => {
    current = policy({ managed: true, local_only: true, local_only_enforced: true });
    render(<LocalOnlyCard />);
    expect(await screen.findByText("Local-only · Managed")).toBeInTheDocument();
    expect(screen.getByText("Set by your organization.")).toBeInTheDocument();
    expect(toggle()).toBeChecked();
    expect(toggle()).toHaveAttribute("aria-disabled", "true");
  });

  it("stays the user's own switch under a policy that only restricts other things", async () => {
    current = policy({ managed: true, local_only: true });
    app.settings = { local_only_mode: true };
    render(<LocalOnlyCard />);
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("get_enterprise_policy"));
    await userEvent.click(toggle());
    expect(app.updateSettings).toHaveBeenCalledWith({ local_only_mode: false });
    expect(screen.queryByText("Local-only · Managed")).not.toBeInTheDocument();
  });
});

describe("sidebar lock", () => {
  const sidebar = () => {
    const onSectionChange = vi.fn();
    render(
      <TooltipProvider>
        <SidebarProvider>
          <Sidebar activeSection="history" onSectionChange={onSectionChange} />
        </SidebarProvider>
      </TooltipProvider>,
    );
    return onSectionChange;
  };

  it("is absent unless Local-only is on", async () => {
    sidebar();
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("get_enterprise_policy"));
    expect(screen.queryByRole("button", { name: /Local-only/ })).not.toBeInTheDocument();
  });

  it("opens Privacy & storage", async () => {
    current = policy({ local_only: true });
    const onSectionChange = sidebar();
    await userEvent.click(await screen.findByRole("button", { name: "Local-only" }));
    expect(onSectionChange).toHaveBeenCalledWith("storage");
  });
});

describe("gated controls", () => {
  it("shows anonymous sharing off and locked", async () => {
    current = policy({ local_only: true, disable_telemetry: true });
    render(<TelemetrySection bare />);
    expect(await screen.findByText("Off in Local-only")).toBeInTheDocument();
    const sharing = screen.getByRole("switch");
    expect(sharing).not.toBeChecked();
    expect(sharing).toHaveAttribute("aria-disabled", "true");
  });

  it("disables cloud transcription keys and use, but not removing a key", async () => {
    render(
      <CloudProvidersPanel
        providers={[["soniox", { name: "soniox", engine: "soniox", kind: "cloud", downloaded: true, requires_setup: false } as never]]}
        value=""
        onValueChange={vi.fn()}
        activeRemoteServer={null}
        onSelect={vi.fn()}
        clearActiveRemote={vi.fn()}
        cloud={{ openCloudModal: vi.fn(), handleCloudDisconnect: vi.fn() } as never}
        blocked="Off in Local-only"
      />,
    );
    expect(screen.getByRole("status")).toHaveTextContent("Off in Local-only");
    expect(screen.getByRole("radio")).toHaveAttribute("aria-disabled", "true");
    await userEvent.click(screen.getByRole("button", { name: "Soniox options" }));
    expect(await screen.findByRole("menuitem", { name: "Replace key" })).toHaveAttribute("aria-disabled", "true");
    expect(screen.getByRole("menuitem", { name: "Remove key" })).not.toHaveAttribute("aria-disabled", "true");
  });

  it("disables finding and adding other computers", () => {
    render(
      <RemoteServersBlock
        remotes={{ remoteServers: [], discoveredServers: [], addServerModalOpen: false } as never}
        visible
        blocked="Off in Local-only"
      />,
    );
    expect(screen.getByText("Off in Local-only")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Find computers" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Add manually" })).toBeDisabled();
  });

  it("disables sharing even if a server was listed as running", () => {
    render(
      <SharingStatusHeader
        pane
        blocked="Off in Local-only"
        enabled
        loading={false}
        activeRemoteServer={null}
        hasShareableModel
        currentSelectionShareable
        modelDisplayName="Base"
        onToggleSharing={vi.fn()}
      />,
    );
    const sharing = screen.getByRole("switch");
    expect(sharing).not.toBeChecked();
    expect(sharing).toHaveAttribute("aria-disabled", "true");
    expect(screen.getByText("Off in Local-only")).toBeInTheDocument();
  });

  const rowProps = (provider: object) =>
    ({
      provider,
      aiSettings: {},
      blocked: "Off in Local-only",
      getError: () => null,
      getModels: () => [],
      isModelsLoading: () => false,
      agentCliProbing: {},
    }) as unknown as ProviderRowProps;
  const rowModel = {
    hasKey: false,
    modelPickerGroups: [],
    selectedModelItem: null,
    reasoningLevels: [],
    agentCliReady: true,
  } as unknown as ProviderRowViewModel;

  it("blocks adding a cloud Polish key but leaves a custom server configurable", () => {
    const { unmount } = render(
      <CloudProviderRow props={rowProps({ id: "openai", name: "OpenAI" })} model={rowModel} />,
    );
    expect(screen.getByRole("button", { name: "Add OpenAI API key" })).toBeDisabled();
    expect(screen.getByText("Off in Local-only")).toBeInTheDocument();
    unmount();
    render(
      <CloudProviderRow
        props={rowProps({ id: "custom", name: "Custom", isCustom: true })}
        model={rowModel}
      />,
    );
    expect(screen.getByRole("button", { name: "Configure Custom" })).toBeEnabled();
  });

  it("does not let a coding CLI be selected", () => {
    render(
      <AgentProviderRow
        props={rowProps({ id: "codex", name: "Codex" })}
        model={{ ...rowModel, hasKey: true }}
      />,
    );
    expect(screen.queryByRole("button", { name: "Select Codex" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Refresh Codex status" })).toBeDisabled();
    expect(screen.getByText("Off in Local-only")).toBeInTheDocument();
  });
});
