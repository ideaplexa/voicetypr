import { useSettings } from "@/contexts/SettingsContext";
import { useActiveTrigger } from "@/hooks/useActiveTrigger";
import { useTranscriptionHistory } from "@/hooks/useTranscriptionHistory";
import { HistoryNotices } from "@/components/history/HistoryNotices";
import { RecentRecordings } from "../sections/RecentRecordings";
import { isMacOS } from "@/lib/platform";
import { shortcutKeyCaps } from "@/lib/shortcut-key-caps";
import type { ScreenId, SettingsPane } from "@/components/navigation";
import type { SourceFilter } from "@/components/sections/models/types";

export function RecordingsTab({
  onTranscribeFile,
  onNavigate,
  onNavigateSettingsPane,
  onSourceFilterChange,
}: {
  onTranscribeFile?: () => void;
  onNavigate?: (screen: ScreenId) => void;
  onNavigateSettingsPane?: (pane: SettingsPane) => void;
  onSourceFilterChange?: (source: SourceFilter) => void;
} = {}) {
  const { settings } = useSettings();
  // Load the full history (generous cap covering any realistic local store); the
  // list itself is paginated client-side in RecentRecordings so rendering stays fast.
  const { history, refreshHistory, isLoading, loadError } = useTranscriptionHistory({
    limit: 10000,
  });
  // Resolve the ACTIVE primary trigger instead of assuming a combo hotkey. A
  // bare-modifier primary intentionally leaves `settings.hotkey` empty (the real
  // trigger lives in ShortcutSettings), so `kbdLabel` falls back to the modifier
  // key token — never the stale "Cmd+Shift+Space" default.
  const { kbdLabel, hotkey, mode, label } = useActiveTrigger(settings);
  // A lone modifier's label already reads well ("Right ⌥"); combos are reformatted.
  const keys = hotkey
    ? shortcutKeyCaps(hotkey, isMacOS ? "darwin" : "windows").join(isMacOS ? "" : "+")
    : kbdLabel;
  const shortcut = label === "Loading shortcut…" || label === "Not set" ? undefined : { mode, keys };

  return (
    <RecentRecordings
      history={history}
      notices={
        <HistoryNotices
          onNavigate={onNavigate}
          onNavigateSettingsPane={onNavigateSettingsPane}
          onSourceFilterChange={onSourceFilterChange}
        />
      }
      onTranscribeFile={onTranscribeFile}
      hotkey={kbdLabel}
      shortcut={shortcut}
      onHistoryUpdate={refreshHistory}
      isLoading={isLoading}
      loadError={loadError}
    />
  );
}
