import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Button } from "@/components/settings/SettingsButton";
import { SettingsPaneRow, SettingsSection } from "@/components/settings/settings-ui";
import type { ScreenId, SettingsPane } from "@/components/navigation";
import { GeneralSettings } from "@/components/sections/GeneralSettings";
import { ShortcutsSection } from "@/components/sections/ShortcutsSection";
import { StorageCleanupCard } from "@/components/sections/recording/StorageCleanupCard";
import { AdvancedSection } from "@/components/sections/AdvancedSection";
import { NetworkSharingCard } from "@/components/sections/NetworkSharingCard";
import { AgentCliSection } from "@/components/sections/AgentCliSection";
import { useSettings } from "@/contexts/SettingsContext";
import { createLogger } from "@/lib/logger";
import { toast } from "sonner";
import {
  HardDrive,
  Keyboard,
  Settings2,
  Share2,
  Terminal,
  Wrench,
  BadgeCheck,
  X,
} from "lucide-react";
import { AccountTab } from "@/components/tabs/AccountTab";
import { DialogClose } from "@/components/ui/dialog";
import { cn } from "@/lib/utils";
import { isMacOS } from "@/lib/platform";

const log = createLogger("settings");
type SettingsPaneGroup = "main" | "Advanced" | "Account";

type SettingsPaneEntry = {
  id: SettingsPane;
  label: string;
  icon: typeof Settings2;
  group: SettingsPaneGroup;
};

export const settingsPanes = [
  { id: "general", label: "General", icon: Settings2, group: "main" },
  { id: "shortcuts", label: "App shortcuts", icon: Keyboard, group: "main" },
  { id: "storage", label: "Storage", icon: HardDrive, group: "main" },
  { id: "network", label: "Network sharing", icon: Share2, group: "Advanced" },
  { id: "agent", label: "CLI & API", icon: Terminal, group: "Advanced" },
  { id: "advanced", label: "Troubleshooting", icon: Wrench, group: "Advanced" },
  { id: "license", label: "License", icon: BadgeCheck, group: "Account" },
] as const satisfies readonly SettingsPaneEntry[];

const settingsPaneGroupOrder: readonly SettingsPaneGroup[] = ["main", "Advanced", "Account"];

export const groupedSettingsPanes = settingsPaneGroupOrder
  .map((group) => ({
    group,
    panes: settingsPanes.filter((entry) => entry.group === group),
  }))
  .filter(({ panes }) => panes.length > 0);

const paneDescriptions: Record<SettingsPane, string> = {
  general: "Appearance, startup, updates and privacy",
  shortcuts: "Extra shortcuts for app actions. Your dictation shortcut lives in Recording.",
  storage: "Where your history and recordings live, and how long they stay.",
  network: isMacOS
    ? "Let your other computers use this Mac to turn speech into text."
    : "Let your other computers use this PC to turn speech into text.",
  agent: "Use Voicetypr from the terminal and from your AI agents.",
  advanced: "Permissions, quick fixes and reset options.",
  license: "Trial status, license activation, and purchase access.",
};

export function SettingsTab({
  pane,
  onPaneChange,
  onNavigate,
  modal = false,
}: {
  modal?: boolean;
  pane: SettingsPane;
  onPaneChange: (pane: SettingsPane) => void;
  onNavigate?: (screen: ScreenId) => void;
}) {
  return (
    <div className="settings-modal-layout flex h-full min-h-0">
      <nav
        aria-label="Settings panes"
        data-pencil-name="Nav"
        className="w-[212px] shrink-0 overflow-y-auto border-r border-border bg-sidebar px-2.5 py-[18px]"
      >
        <h1 className="px-2.5 pb-3 text-[15px] leading-[18px] font-semibold">Settings</h1>
        <div className="flex flex-col gap-0.5">
          {groupedSettingsPanes.map(({ group, panes }) => (
            <div key={group} className="flex flex-col gap-0.5">
              {group !== "main" ? (
                <p className="px-2.5 pt-[14px] pb-1 text-[10.5px] leading-[13px] font-semibold uppercase tracking-[0.6px] text-muted-foreground">
                  {group}
                </p>
              ) : null}
              {panes.map((entry) => {
                const Icon = entry.icon;
                return (
                  <button
                    key={entry.id}
                    data-pencil-name={`Tab ${entry.label}`}
                    type="button"
                    onClick={() => onPaneChange(entry.id)}
                    aria-current={pane === entry.id ? "page" : undefined}
                    className={cn(
                      "flex w-full items-center gap-[9px] rounded-lg px-2.5 py-[7px] text-left text-[13px] leading-[17px] font-medium text-muted-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2",
                      pane === entry.id
                        ? "bg-card hover:bg-card font-semibold text-foreground shadow-[0_1px_2px_#0000000f] dark:bg-[#2A2A2D] dark:hover:bg-[#2A2A2D] dark:shadow-[inset_0_0_0_1px_#FFFFFF0F]"
                        : "hover:bg-black/[0.04] dark:hover:bg-white/[0.05]",
                    )}
                  >
                    <Icon
                      aria-hidden="true"
                      className={cn("size-[15px] shrink-0", pane === entry.id && "text-sage")}
                    />
                    {entry.label}
                  </button>
                );
              })}
            </div>
          ))}
        </div>
      </nav>
      <div
        data-pencil-name="Content"
        className="flex min-w-0 flex-1 flex-col gap-[14px] pt-[18px] pr-[18px] pb-6 pl-7"
      >
        <header data-pencil-name="Head" className="flex shrink-0 items-start justify-between gap-3">
          <div className="pt-1">
            <h2
              id="settings-pane-title"
              className="text-[18px] leading-[22px] font-semibold tracking-[-0.3px]"
            >
              {settingsPanes.find((entry) => entry.id === pane)?.label}
            </h2>
            <p
              id="settings-pane-description"
              className="mt-0.5 text-[12.5px] leading-[16px] text-muted-foreground"
            >
              {paneDescriptions[pane]}
            </p>
          </div>
          {modal ? (
            <div className="flex items-center gap-2">
              <kbd className="rounded-[5px] bg-muted px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">
                esc
              </kbd>
              <DialogClose
                aria-label="Close Settings"
                className="flex size-7 items-center justify-center rounded-[8px] bg-muted text-muted-foreground hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2"
              >
                <X className="size-[15px]" />
              </DialogClose>
            </div>
          ) : null}
        </header>
        <div
          key={pane}
          data-pencil-name="Pane content"
          data-settings-pane={pane}
          className="settings-modal-pane flex min-h-0 min-w-0 flex-1 flex-col gap-3 overflow-x-hidden overflow-y-auto [&_[data-slot=select-trigger]]:rounded-[10px] [&_[data-slot=input]]:rounded-[10px]"
        >
          {pane === "general" ? (
            <>
              <GeneralSettings embedded onOpenShortcuts={() => onPaneChange("shortcuts")} />
            </>
          ) : null}
          {pane === "shortcuts" ? (
            <>
              <ShortcutsSection pane />
            </>
          ) : null}
          {pane === "storage" ? (
            <>
              <SettingsSection label="History">
                <StorageCleanupCard pane />
              </SettingsSection>
              <StorageFilesCard onNavigate={onNavigate} />
            </>
          ) : null}
          {pane === "network" ? (
            <>
              <NetworkSharingCard pane />
            </>
          ) : null}
          {pane === "agent" ? (
            <>
              <AgentCliSection />
            </>
          ) : null}
          {pane === "advanced" ? (
            <div className="[&>div>header]:hidden">
              <AdvancedSection embedded />
            </div>
          ) : null}
          {pane === "license" ? <AccountTab embedded /> : null}
        </div>
      </div>
    </div>
  );
}

function StorageFilesCard({ onNavigate }: { onNavigate?: (screen: ScreenId) => void }) {
  const { settings } = useSettings();
  const [folder, setFolder] = useState<string | null>(null);
  useEffect(() => {
    void invoke<string>("get_recordings_directory")
      .then(setFolder)
      .catch(() => setFolder(null));
  }, []);
  return (
    <SettingsSection label="Files">
      {settings?.save_recordings ? (
        <SettingsPaneRow
          title="Recordings folder"
          description={<span className="font-mono">{folder ?? "Recordings"}</span>}
          control={
            <Button
              variant="outline"
              size="sm"
              onClick={async () => {
                try {
                  await invoke("open_recordings_folder");
                } catch (error) {
                  log.error("Failed to open recordings folder:", error);
                  toast.error("Failed to open recordings folder");
                }
              }}
            >
              Open folder
            </Button>
          }
        />
      ) : null}
      <SettingsPaneRow
        title="Transcription models"
        description="Downloaded transcription models are managed in Transcription."
        control={
          <Button variant="outline" size="sm" onClick={() => onNavigate?.("transcription")}>
            Manage in Transcription
          </Button>
        }
      />
    </SettingsSection>
  );
}
