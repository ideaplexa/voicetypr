import { invoke } from "@tauri-apps/api/core";
import { useEffect } from "react";
import { toast } from "sonner";
import type { ScreenId, SettingsPane } from "@/components/navigation";
import { SETUP_STEPS, continueSetup, setupLeftForLater } from "@/components/onboarding/setupSteps";
import type { SourceFilter } from "@/components/sections/models/types";
import { useLicense } from "@/contexts/LicenseContext";
import { useDownloadProgress } from "@/contexts/ModelManagementContext";
import { useReadiness } from "@/contexts/ReadinessContext";
import { useSettings } from "@/contexts/SettingsContext";
import { useActiveTrigger } from "@/hooks/useActiveTrigger";
import { useKeptRecordings } from "@/hooks/useKeptRecordings";
import { useUpdateStatus } from "@/hooks/useUpdateStatus";
import { discardKeptRecording, useDiscardedRecordings } from "@/lib/kept-discard";
import { firstWeekActive } from "@/lib/first-week";
import { homeNeeds, type NeedRow } from "@/lib/home-needs";
import { homeStatus } from "@/lib/home-readiness";
import { deliveryError } from "@/lib/kept-delivery";
import { languageNotice, useLanguageStatus } from "@/lib/language-status";
import { isMacOS } from "@/lib/platform";
import { usePolishCanRun } from "@/lib/polish-ready";
import { shortcutNotice, useShortcutStatus } from "@/lib/shortcut-status";
import { useWritingSettings } from "@/state/writingSettings";
import { FirstWeekStrip } from "./FirstWeekStrip";
import { NeedsStrip } from "./NeedsStrip";
import { useActiveRemoteLabel } from "./useActiveRemoteLabel";

/** What sits above History: things that need the user, then today's first-week line. */
export function HistoryNotices({ onNavigate, onNavigateSettingsPane, onSourceFilterChange }: {
  onNavigate?: (section: ScreenId) => void;
  onNavigateSettingsPane?: (pane: SettingsPane) => void;
  onSourceFilterChange?: (source: SourceFilter) => void;
}) {
  const readiness = useReadiness();
  const { settings, updateSettings } = useSettings();
  const { status: license, checkFailed } = useLicense();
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
  const model = settings?.current_model ?? "";
  const modelProgress = useDownloadProgress((progress) => progress[model]);
  const engine = settings?.current_model_engine ?? "whisper";
  const status = homeStatus({ model, engine, modelAvailable: readiness.selectedModelAvailable, canRecord: readiness.canRecord, remoteSelected: readiness.remoteSelected, remoteAvailable: readiness.remoteAvailable, remoteLabel, downloadProgress: modelProgress ?? null, licenseValid: readiness.licenseValid, licenseStatus: readiness.licenseStatus, hasMicrophonePermission: readiness.hasMicrophonePermission });

  useEffect(() => { void loadWriting(); }, [loadWriting]);
  const polishOn = polishReady === null ? null : polishReady === "works";

  // The row waits for settings, so Continue setup always has something to save.
  const setupStep = settings ? setupLeftForLater() : null;
  // A failed licence check says nothing current about the trial.
  const trialDaysLeft = !checkFailed && license?.status === "trial" ? license.trial_days_left ?? null : null;
  const needs = homeNeeds({ kept: kept.filter((clip) => !discarded.has(clip.id)), updateVersion: update.install === "restart_pending" ? update.restartVersion : (update.available?.version ?? null), updateInstall: update.install, status, accessibilityMissing: isMacOS && readiness.hasAccessibilityPermission === false, setupLeftAt: setupStep ? SETUP_STEPS[setupStep].label : null, language: languageNotice(languageStatus), shortcut: shortcutNotice(shortcutStatus), trialDaysLeft });
  const dictionaryEmpty = writingLoaded ? writing.custom_words.length + writing.replacements.length + writing.snippets.length === 0 : null;

  const act = (row: NeedRow) => {
    const action = row.action;
    if (action.kind === "install") void update.promptInstall();
    else if (action.kind === "restart") void update.restartNow();
    else if (action.kind === "pane") onNavigateSettingsPane?.(action.pane);
    // Setup shows once reopening is saved, on the step it remembered, so its first
    // try is armed only when the backend allows it.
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

  return (
    <>
      <NeedsStrip rows={needs} onAct={act} />
      {/* Tap or hold already holds to talk, so it is never nudged to switch. */}
      {firstWeekActive(settings?.first_week) && (
        <FirstWeekStrip sourceReady={status.ready} polishOn={polishOn} polishReady={polishReady} dictionaryEmpty={dictionaryEmpty} holdToTalk={settings ? trigger.mode !== "toggle" : null} onNavigate={onNavigate} onNavigateSettingsPane={onNavigateSettingsPane} />
      )}
    </>
  );
}
