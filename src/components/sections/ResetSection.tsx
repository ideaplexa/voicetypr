import { SettingsCard, SettingRow } from "@/components/settings/settings-ui";
import { Button } from "@/components/settings/SettingsButton";
import { useSettings } from "@/contexts/SettingsContext";
import { createLogger } from "@/lib/logger";
import { forgetResumeStep } from "@/components/onboarding/setupSteps";
import type { ResetResult } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { ask } from "@tauri-apps/plugin-dialog";
import { relaunch } from "@tauri-apps/plugin-process";
import { Loader2, RefreshCw, RotateCcw, Trash2 } from "lucide-react";
import { useState } from "react";
import { toast } from "sonner";
import { SettingsPaneCard, SettingsPaneRow } from "@/components/settings/settings-ui";

const log = createLogger("reset-settings");

export function ResetSection({ pane = false }: { pane?: boolean } = {}) {
  const { updateSettings } = useSettings();
  const [isResetting, setIsResetting] = useState(false);

  const handleResetOnboarding = async () => {
    try {
      // Forgotten first, so the setup this opens starts at the welcome.
      forgetResumeStep();
      await updateSettings({ onboarding_completed: false });
      toast.success("Setup will run again");
    } catch (error) {
      log.error("Failed to reset onboarding:", error);
      toast.error("Couldn't start setup again");
    }
  };

  const restartAfterReset = async () => {
    try {
      await relaunch();
    } catch (error) {
      log.error("Failed to restart after reset:", error);
      toast.error("Reset finished, but Voicetypr couldn't restart. Quit and reopen it.", {
        duration: Infinity,
      });
    }
  };

  const handleResetAppData = async () => {
    const confirmed = await ask(
      "This can't be undone. It permanently deletes your settings, history, recordings and downloaded models. Your license and API keys are kept.\n\nVoicetypr restarts when the reset is done.\n\nAre you sure?",
      {
        title: "Erase app data",
        okLabel: "Erase everything",
        cancelLabel: "Cancel",
        kind: "warning",
      },
    );

    if (!confirmed) return;

    setIsResetting(true);
    try {
      const result = await invoke<ResetResult>("reset_app_data");
      if (!result.success) {
        toast.error(result.errors.join("\n") || "Failed to reset app data");
        setIsResetting(false);
        return;
      }
      if (result.warnings?.length) {
        let restartRequested = false;
        const restartOnce = () => {
          if (restartRequested) return;
          restartRequested = true;
          void restartAfterReset();
        };
        toast.warning(
          "Reset finished. macOS permissions couldn't be reset; you can remove Voicetypr under System Settings → Privacy & Security.",
          {
            duration: Infinity,
            action: { label: "Restart now", onClick: restartOnce },
            onDismiss: restartOnce,
          },
        );
      } else {
        toast.success("App data reset successfully. Restarting...");
        setTimeout(() => {
          void restartAfterReset();
        }, 1000);
      }
    } catch (error) {
      log.error("Failed to reset app data:", error);
      toast.error("Failed to reset app data");
      setIsResetting(false);
    }
  };

  if (pane)
    return (
      <SettingsPaneCard title="Reset">
        <SettingsPaneRow
          title="Run setup again"
          description="Go through the first-time setup once more."
          control={
            <Button variant="outline" size="sm" onClick={handleResetOnboarding}>
              Run setup
            </Button>
          }
        />
        <SettingsPaneRow
          title="Erase app data"
          description="Deletes settings, history, recordings and downloaded models, then restarts. Keeps your license and API keys."
          control={
            <Button
              variant="destructive"
              size="sm"
              disabled={isResetting}
              onClick={handleResetAppData}
            >
              {isResetting ? "Erasing…" : "Erase…"}
            </Button>
          }
        />
      </SettingsPaneCard>
    );

  return (
    <SettingsCard
      icon={RotateCcw}
      title="Reset app / start over"
      description="Re-run setup or clear app data while keeping your license and API keys."
    >
      <SettingRow title="Run setup again" description="Go through the first-time setup once more">
        <Button variant="outline" size="sm" onClick={handleResetOnboarding}>
          <RefreshCw className="h-3 w-3" />
          Run setup
        </Button>
      </SettingRow>

      <div className="mt-4 border-t border-border pt-4">
        <p className="mb-1 text-[13.5px] font-semibold text-foreground">Erase app data</p>
        <p className="mb-2 text-[12.5px] text-muted-foreground">
          Clear app data and settings to start over
        </p>
        <ul className="mb-3 list-inside list-disc space-y-0.5 text-xs text-muted-foreground">
          <li>Delete all transcription history</li>
          <li>Delete all saved recordings</li>
          <li>Remove all downloaded models</li>
          <li>Clear all settings and preferences</li>
          <li>Reset system permissions</li>
          <li>Keep your license and API keys</li>
        </ul>
        <Button
          variant="destructive"
          size="sm"
          disabled={isResetting}
          onClick={handleResetAppData}
          className="w-full"
        >
          {isResetting ? (
            <>
              <Loader2 className="mr-2 h-4 w-4 animate-spin" />
              Erasing...
            </>
          ) : (
            <>
              <Trash2 className="mr-2 h-4 w-4" />
              Erase app data
            </>
          )}
        </Button>
      </div>
    </SettingsCard>
  );
}
