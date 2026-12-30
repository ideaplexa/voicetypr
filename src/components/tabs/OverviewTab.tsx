import { deliveryError } from "@/lib/kept-delivery";
import { invoke } from "@tauri-apps/api/core";
import { useEffect } from "react";
import { toast } from "sonner";
import { SettingsPage } from "@/components/settings/settings-ui";
import { useReadiness } from "@/contexts/ReadinessContext";
import { useDownloadProgress } from "@/contexts/ModelManagementContext";
import { useSettings } from "@/contexts/SettingsContext";
import { useActiveTrigger } from "@/hooks/useActiveTrigger";
import { useKeptRecordings } from "@/hooks/useKeptRecordings";
import { useTranscriptionHistory } from "@/hooks/useTranscriptionHistory";
import { useUpdateStatus } from "@/hooks/useUpdateStatus";
import { discardKeptRecording, useDiscardedRecordings } from "@/lib/kept-discard";
import { homeStatus } from "@/lib/home-readiness";
import { homeNeeds, homeTips, type NeedRow, type TipRow } from "@/lib/home-needs";
import { languageNotice, useLanguageStatus } from "@/lib/language-status";
import { shortcutNotice, useShortcutStatus } from "@/lib/shortcut-status";
import { isMacOS } from "@/lib/platform";
import { shortcutKeyCaps } from "@/lib/shortcut-key-caps";
import { useWritingSettings } from "@/state/writingSettings";
import type { ScreenId, SettingsPane } from "@/components/navigation";
import type { SourceFilter } from "@/components/sections/models/types";
import { useActiveRemoteLabel } from "./overview/useActiveRemoteLabel";
import { MoreFromVoicetypr, NeedsYou } from "./overview/NeedsAndTips";
import { FirstWeekCard } from "./overview/FirstWeekCard";
import { HomeHero } from "./overview/HomeHero";
import { RecentDictations } from "./overview/RecentDictations";
import { firstWeekActive } from "@/lib/first-week";
import { usePolishCanRun } from "@/lib/polish-ready";
import { SETUP_STEPS, continueSetup, setupLeftForLater } from "@/components/onboarding/setupSteps";

export function OverviewTab({ onNavigate, onNavigateSettingsPane, onSourceFilterChange }: { onNavigate?: (section: ScreenId) => void; onNavigateSettingsPane?: (pane: SettingsPane) => void; onSourceFilterChange?: (source: SourceFilter) => void }) {
  const readiness = useReadiness();
  const { settings, updateSettings } = useSettings();
  const trigger = useActiveTrigger(settings);
  const polishReady = usePolishCanRun();
  const remoteLabel = useActiveRemoteLabel(readiness.remoteSelected);
  const { kept, refresh: refreshKept } = useKeptRecordings();
  const discarded = useDiscardedRecordings();
  const update = useUpdateStatus();
  const languageStatus = useLanguageStatus();
  const shortcutStatus = useShortcutStatus();
  const writing = useWritingSettings((state) => state.settings);
  const writingLoaded = useWritingSettings((state) => state.loaded);
  const loadWriting = useWritingSettings((state) => state.load);
  const recent = useTranscriptionHistory({ limit: 4, includeTotalCount: true });
  const model = settings?.current_model ?? "";
  const modelProgress = useDownloadProgress((progress) => progress[model]);
  const engine = settings?.current_model_engine ?? "whisper";
  const status = homeStatus({ model, engine, modelAvailable: readiness.selectedModelAvailable, canRecord: readiness.canRecord, remoteSelected: readiness.remoteSelected, remoteAvailable: readiness.remoteAvailable, remoteLabel, downloadProgress: modelProgress ?? null, licenseValid: readiness.licenseValid, licenseStatus: readiness.licenseStatus, hasMicrophonePermission: readiness.hasMicrophonePermission });
  const caps = trigger.hotkey
    ? shortcutKeyCaps(trigger.hotkey, isMacOS ? "darwin" : "windows")
    : trigger.kbdLabel && trigger.kbdLabel !== "Not set" ? [trigger.kbdLabel] : [];
  const holdToTalk = trigger.mode === "push_to_talk";

  useEffect(() => { void loadWriting(); }, [loadWriting]);
  const polishOn = polishReady === null ? null : polishReady === "works";

  // Home is on screen only once setup was left, even when saving that failed this session.
  // The row waits for settings, so Continue setup always has something to save.
  const setupStep = settings ? setupLeftForLater() : null;
  const needs = homeNeeds({ kept: kept.filter((clip) => !discarded.has(clip.id)), updateVersion: update.install === "restart_pending" ? update.restartVersion : (update.available?.version ?? null), updateInstall: update.install, status, accessibilityMissing: isMacOS && readiness.hasAccessibilityPermission === false, setupLeftAt: setupStep ? SETUP_STEPS[setupStep].label : null, language: languageNotice(languageStatus), shortcut: shortcutNotice(shortcutStatus) });
  const dictionaryEmpty = writingLoaded ? writing.custom_words.length + writing.replacements.length + writing.snippets.length === 0 : null;
  const tips = homeTips({ polishOn, dictionaryEmpty });

  const act = (row: NeedRow) => {
    const action = row.action;
    if (action.kind === "install") void update.promptInstall();
    else if (action.kind === "restart") void update.restartNow();
    else if (action.kind === "pane") onNavigateSettingsPane?.(action.pane);
    // Setup shows again, on the step it remembered.
    // Setup shows once reopening is saved, so its first try is armed only when the backend allows it.
    else if (action.kind === "setup") {
      void Promise.resolve(updateSettings({ onboarding_completed: false }, { publishAfterSave: true }))
        .catch(() => { toast.error("Couldn't reopen setup. Try again."); })
        .finally(continueSetup);
    }
    else if (action.kind === "screen") { if (action.source) onSourceFilterChange?.(action.source); onNavigate?.(action.screen); }
    else if (action.kind === "use_source")
      void Promise.resolve(updateSettings({ current_model: action.model, current_model_engine: action.engine }))
        .catch(() => { toast.error("Couldn't switch the model. Pick it in Transcription."); });
    else if (action.kind === "discard") discardKeptRecording(action.id, refreshKept);
    else void invoke(action.anyway ? "transcribe_anyway" : "retry_kept_dictation", action.anyway ? { id: action.id } : { id: action.id, engine: action.engine }).catch((error: unknown) => { toast.error(deliveryError(error) ?? "Couldn't retry that recording. It may have expired, or the engine may no longer be ready."); }).finally(() => void refreshKept());
  };
  const openTip = (tip: TipRow) => onNavigate?.(tip.screen);
  const openHistory = () => onNavigate?.("history");

  return <SettingsPage wide container className="min-h-full gap-[18px]">
    <HomeHero caps={caps} hybrid={trigger.mode === "hybrid"} holdToTalk={holdToTalk} readyLabel={status.ready ? status.label : null} statusLabel={status.pending ? status.label : null} onStatusOpen={() => onNavigate?.("transcription")} />
    <NeedsYou rows={needs} onAct={act} />
    <RecentDictations
      history={recent.history}
      totalCount={recent.totalCount}
      isLoading={recent.isLoading}
      loadError={recent.loadError}
      onRetry={() => void recent.refreshHistory()}
      shortcutCaps={caps}
      onOpenHistory={openHistory}
    />
    {firstWeekActive(settings?.first_week)
      ? <FirstWeekCard sourceReady={status.ready} polishOn={polishOn} polishReady={polishReady} dictionaryEmpty={dictionaryEmpty} holdToTalk={settings ? holdToTalk : null} shortcut={caps} onNavigate={onNavigate} onNavigateSettingsPane={onNavigateSettingsPane} />
      : <MoreFromVoicetypr tips={tips} onOpen={openTip} />}
  </SettingsPage>;
}
