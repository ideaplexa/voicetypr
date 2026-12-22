import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Button } from "@/components/settings/SettingsButton";
import { SettingsPaneRow } from "@/components/settings/settings-ui";
import { PRIMARY_RECORDING_ACTIONS } from "@/components/sections/shortcuts/shortcutUtils";
import { createLogger } from "@/lib/logger";
import type { ShortcutSettings } from "@/types/shortcuts";

const log = createLogger("settings");

export function GeneralShortcutsSummary({ onOpenShortcuts }: { onOpenShortcuts?: () => void }) {
  const [activeCount, setActiveCount] = useState<number | null>(null);

  useEffect(() => {
    let cancelled = false;
    void invoke<ShortcutSettings>("get_shortcut_settings")
      .then((settings) => {
        if (cancelled) return;
        setActiveCount(
          (settings.bindings ?? []).filter(
            (binding) => binding.enabled && !PRIMARY_RECORDING_ACTIONS.has(binding.action),
          ).length,
        );
      })
      .catch((error) => {
        log.warn("Failed to load shortcut summary:", error);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  return (
    <SettingsPaneRow
      title="App shortcuts"
      description={
        activeCount === null
          ? "Extra shortcuts for app actions."
          : `${activeCount} active ${activeCount === 1 ? "shortcut" : "shortcuts"}.`
      }
      control={
        <Button variant="outline" size="sm" aria-label="Open App shortcuts" onClick={onOpenShortcuts}>
          Open
        </Button>
      }
    />
  );
}
