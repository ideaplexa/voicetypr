import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, it, expect, vi } from "vitest";
import { TabContainer } from "./TabContainer";
import { useState } from "react";
import { Sidebar } from "@/components/Sidebar";
import { SidebarProvider } from "@/components/ui/sidebar";
import { resolveScreen } from "@/components/navigation";
import type { SettingsPane } from "@/components/navigation";
import type { ScreenId } from "@/components/navigation";

vi.mock("./RecordingsTab", () => ({
  RecordingsTab: ({
    onTranscribeFile,
    onNavigateSettingsPane,
  }: {
    onTranscribeFile?: () => void;
    onNavigateSettingsPane?: (pane: SettingsPane) => void;
  }) => (
    <>
      <h1>History screen</h1>
      <button onClick={onTranscribeFile}>Transcribe a file…</button>
      <button onClick={() => onNavigateSettingsPane?.("shortcuts")}>Status chip</button>
    </>
  ),
}));
vi.mock("./InsightsTab", () => ({ InsightsTab: () => <h1>Insights</h1> }));
vi.mock("./RecordingTab", () => ({ RecordingTab: () => <h1>Recording screen</h1> }));
const platform = vi.hoisted(() => ({ isMacOS: true }));
vi.mock("@/lib/platform", () => platform);
vi.mock("@/contexts/LicenseContext", () => ({
  useLicense: () => ({ status: { status: "licensed", trial_days_left: 0 } }),
}));
vi.mock("./ModelsTab", () => ({
  ModelsTab: ({ sourceFilter }: { sourceFilter?: string }) => (
    <h1>Transcription screen {sourceFilter}</h1>
  ),
}));
vi.mock("@tauri-apps/api/app", () => ({ getVersion: vi.fn().mockResolvedValue("2.1.0") }));
vi.mock("@/components/sections/GeneralSettings", () => ({
  GeneralSettings: () => <p>General controls</p>,
}));
vi.mock("@/components/sections/ShortcutsSection", () => ({
  ShortcutsSection: () => <p>Shortcut controls</p>,
}));
vi.mock("@/components/sections/AdvancedSection", () => ({
  AdvancedSection: () => <p>Troubleshooting controls</p>,
}));
vi.mock("@/components/sections/NetworkSharingCard", () => ({
  NetworkSharingCard: () => <p>Network controls</p>,
}));
vi.mock("@/components/sections/AgentCliSection", () => ({
  AgentCliSection: () => <p>CLI controls</p>,
}));
vi.mock("./EnhancementsTab", () => ({ EnhancementsTab: () => <h1>Polish screen</h1> }));
vi.mock("@/components/sections/DictionarySection", () => ({
  DictionarySection: () => <h1>Dictionary screen</h1>,
}));
vi.mock("./AccountTab", () => ({ AccountTab: () => <h1>License screen</h1> }));
vi.mock("../sections/ReportProblemSection", () => ({
  ReportProblemSection: ({
    onNavigateSettingsPane,
  }: {
    onNavigateSettingsPane: (pane: SettingsPane) => void;
  }) => (
    <>
      <h1>Help screen</h1>
      <button onClick={() => onNavigateSettingsPane("advanced")}>Troubleshooting</button>
      <button onClick={() => onNavigateSettingsPane("shortcuts")}>App shortcuts</button>
    </>
  ),
}));
vi.mock("../sections/AudioUploadSection", () => ({
  AudioUploadSection: () => <p>Choose audio file</p>,
}));

const menuNavigation = vi.hoisted(() => ({
  handler: undefined as undefined | ((payload: { screen: ScreenId }) => void),
}));
vi.mock("@/hooks/useTauriEvent", () => ({
  useTauriEvent: (event: string, handler: (payload: { screen: ScreenId }) => void) => {
    if (event === "main-navigate") menuNavigation.handler = handler;
  },
}));

describe("TabContainer destinations", () => {
  beforeEach(() => {
    platform.isMacOS = true;
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
  });
  it.each<[ScreenId, string]>([
    ["home", "History screen"],
    ["history", "History screen"],
    ["insights", "Insights"],
    ["transcription", "Transcription screen"],
    ["polish", "Polish screen"],
    ["dictionary", "Dictionary screen"],
    ["recording", "Recording screen"],
    ["settings", "Settings"],
    ["help", "Help screen"],
    ["license", "License screen"],
  ])("opens %s with its existing content", async (id, heading) => {
    render(<TabContainer activeSection={id} />);
    expect(
      await screen.findByRole("heading", { name: heading, level: heading === "Settings" ? 1 : undefined }),
    ).toBeInTheDocument();
  });

  it.each<[ScreenId, string]>([
    ["overview", "History screen"],
    ["recordings", "History screen"],
    ["models", "Transcription screen"],
    ["formatting", "Polish screen"],
    ["general", "Settings"],
    ["shortcuts", "Settings"],
    ["network", "Settings"],
    ["agent", "Settings"],
    ["advanced", "Settings"],
    ["report-problem", "Help screen"],
  ])("keeps the %s alias reachable", async (id, heading) => {
    render(<TabContainer activeSection={id} />);
    expect(
      await screen.findByRole("heading", { name: heading, level: heading === "Settings" ? 1 : undefined }),
    ).toBeInTheDocument();
  });

  it("never remounts History when navigating between its aliases", async () => {
    const view = render(<TabContainer activeSection="history" />);
    const page = screen.getByRole("heading", { name: "History screen" });
    for (const id of ["home", "overview", "recordings", "audio", "history"] as const) {
      view.rerender(<TabContainer activeSection={id} />);
      expect(screen.getByRole("heading", { name: "History screen", hidden: true })).toBe(page);
    }
  });

  it("reopens file transcription on repeated native menu navigation", async () => {
    const user = userEvent.setup();
    render(<TabContainer activeSection="audio" />);
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    act(() => menuNavigation.handler?.({ screen: "audio" }));
    expect(screen.getByRole("dialog")).toBeInTheDocument();
  });

  it("passes Cloud filter to Transcription", async () => {
    render(<TabContainer activeSection="transcription" sourceFilter="cloud" />);
    expect(await screen.findByRole("heading", { name: "Transcription screen cloud" })).toBeInTheDocument();
  });

  it("applies an alias after an inner Settings pane click", async () => {
    const user = userEvent.setup();
    const view = render(<TabContainer activeSection="settings" />);
    await user.click(await screen.findByRole("button", { name: "App shortcuts" }));
    expect(await screen.findByText("Shortcut controls")).toBeInTheDocument();
    view.rerender(<TabContainer activeSection="general" />);
    expect(await screen.findByRole("button", { name: "General" })).toHaveAttribute(
      "aria-current",
      "page",
    );
    expect(await screen.findByText("General controls")).toBeInTheDocument();
  });

  it("reports inner Settings pane clicks to navigation", async () => {
    const onSettingsPaneChange = vi.fn();
    render(
      <TabContainer
        activeSection="settings"
        settingsPane="general"
        onSettingsPaneChange={onSettingsPaneChange}
      />,
    );
    await userEvent.click(await screen.findByRole("button", { name: "App shortcuts" }));
    expect(onSettingsPaneChange).toHaveBeenCalledWith("shortcuts");
  });

  it("opens file transcription from History and from the audio alias", async () => {
    const user = userEvent.setup();
    const view = render(<TabContainer activeSection="history" />);
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    await user.click(screen.getByRole("button", { name: "Transcribe a file…" }));
    expect(screen.getByRole("dialog", { name: "Transcribe a file" })).toHaveTextContent(
      "Choose audio file",
    );
    expect(screen.getAllByRole("heading", { name: "Transcribe a file" })).toHaveLength(1);
    view.rerender(<TabContainer activeSection="audio" />);
    expect(screen.getByRole("dialog", { name: "Transcribe a file" })).toBeInTheDocument();
  });
  it.each([
    ["Troubleshooting", "Troubleshooting controls"],
    ["App shortcuts", "Shortcut controls"],
  ])("navigates Help's %s tile to its Settings pane", async (label, controls) => {
    function Shell() {
      const [activeSection, setActiveSection] = useState<ScreenId>("help");
      return <TabContainer activeSection={activeSection} onNavigate={setActiveSection} />;
    }
    render(<Shell />);
    await userEvent.click(await screen.findByRole("button", { name: label }));
    expect(await screen.findByRole("heading", { name: "Settings" })).toBeInTheDocument();
    expect(await screen.findByText(controls)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: label })).toHaveAttribute("aria-current", "page");
  });
  it.each([
    ["Troubleshooting", "Troubleshooting controls"],
    ["App shortcuts", "Shortcut controls"],
  ] as const)(
    "keeps Help's %s destination with the app's controlled navigation",
    async (label, controls) => {
      const onNavigate = vi.fn();
      function Shell() {
        const [navigation, setNavigation] = useState<{
          activeSection: ScreenId;
          settingsPane?: SettingsPane;
        }>({ activeSection: "help" });
        return (
          <TabContainer
            {...navigation}
            onNavigate={(activeSection) => {
              onNavigate(activeSection);
              setNavigation({ activeSection, settingsPane: "general" });
            }}
            onSettingsPaneChange={(settingsPane) =>
              setNavigation({ activeSection: "settings", settingsPane })
            }
          />
        );
      }
      render(<Shell />);
      await userEvent.click(await screen.findByRole("button", { name: label }));
      expect(await screen.findByText(controls)).toBeInTheDocument();
      expect(screen.getByRole("button", { name: label })).toHaveAttribute("aria-current", "page");
      expect(onNavigate).not.toHaveBeenCalled();
    },
  );
});

describe("Settings modal navigation", () => {
  beforeEach(() => {
    platform.isMacOS = true;
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
  });

  it.each(["macos", "windows"])(
    "opens with the focused %s shortcut, traps focus and returns it on Escape",
    async (os) => {
      platform.isMacOS = os === "macos";
      render(<TabContainer activeSection="home" />);
      const trigger = screen.getByRole("button", { name: "Status chip" });
      trigger.focus();
      fireEvent.keyDown(window, {
        key: ",",
        metaKey: platform.isMacOS,
        ctrlKey: !platform.isMacOS,
      });
      const dialog = await screen.findByRole("dialog", { name: "General" });
      expect(dialog).toHaveAttribute("aria-labelledby", "settings-pane-title");
      await userEvent.tab();
      expect(dialog).toContainElement(document.activeElement as HTMLElement);
      await userEvent.keyboard("{Escape}");
      await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
      expect(trigger).toHaveFocus();
      expect(screen.getByRole("heading", { name: "History screen" })).toBeInTheDocument();
    },
  );

  it("ignores shortcuts while unfocused or with the other platform modifier", () => {
    render(<TabContainer activeSection="home" />);
    vi.mocked(document.hasFocus).mockReturnValue(false);
    fireEvent.keyDown(window, { key: ",", metaKey: true });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    vi.mocked(document.hasFocus).mockReturnValue(true);
    fireEvent.keyDown(window, { key: ",", ctrlKey: true });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("opens a History status chip at its pane and restores focus when closed", async () => {
    render(<TabContainer activeSection="home" />);
    const trigger = screen.getByRole("button", { name: "Status chip" });
    await userEvent.click(trigger);
    expect(screen.getByRole("dialog", { name: "App shortcuts" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Close Settings" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(trigger).toHaveFocus();
  });

  it("preserves the mounted page when a settings deep link arrives", async () => {
    const view = render(<TabContainer activeSection="history" />);
    const page = screen.getByRole("heading", { name: "History screen" });
    view.rerender(<TabContainer activeSection="network" />);
    expect(screen.getByRole("dialog", { name: "Network sharing" })).toBeInTheDocument();
    expect(document.body).toContainElement(page);
    await userEvent.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(screen.getByRole("heading", { name: "History screen" })).toBe(page);
  });

  it.each([
    "general",
    "shortcuts",
    "network",
    "agent",
    "advanced",
    "storage",
    "license",
  ] as const)("resolves the old %s id to a modal pane", (id) => {
    expect(resolveScreen(id)).toEqual({ screen: "settings", pane: id });
  });

  it.each([
    ["privacy", "storage"],
    ["about", "general"],
  ] as const)("sends the retired %s id to %s", (id, pane) => {
    expect(resolveScreen(id)).toEqual({ screen: "settings", pane });
  });
});

it.each([true, false])(
  "opens Settings and the License chip from the sidebar (expanded: %s)",
  async (expanded) => {
    function Shell() {
      const [active, setActive] = useState<ScreenId>("history");
      return (
        <SidebarProvider defaultOpen={expanded}>
          <Sidebar activeSection={active} onSectionChange={setActive} />
          <TabContainer activeSection={active} onNavigate={setActive} />
        </SidebarProvider>
      );
    }
    render(<Shell />);
    const settings = screen.getByRole("button", { name: "Settings" });
    await userEvent.click(settings);
    expect(screen.getByRole("dialog", { name: "General" })).toBeInTheDocument();
    await userEvent.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(settings).toHaveFocus();
    await userEvent.click(screen.getByRole("button", { name: "Pro. Open License" }));
    expect(screen.getByRole("dialog", { name: "License & account" })).toBeInTheDocument();
  },
);
