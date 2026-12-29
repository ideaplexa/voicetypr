import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import { X } from "lucide-react";
import { Button } from "@/components/settings/SettingsButton";
import { useReadiness } from "@/contexts/ReadinessContext";
import { useSettings } from "@/contexts/SettingsContext";
import { useRealtimeWords } from "@/components/sections/models/useRealtimeWords";
import { useRecordingHotkey } from "@/components/sections/recording/useRecordingHotkey";
import { isShareableEngine } from "@/components/sections/network-sharing/sharingUtils";
import type { SharingStatus } from "@/components/sections/network-sharing/types";
import type { ScreenId, SettingsPane } from "@/components/navigation";
import { advanceFirstWeek, firstWeekCard, FIRST_WEEK_LENGTH, localDate, retireFirstWeekCard, type FirstWeekCardId } from "@/lib/first-week";
import { createLogger } from "@/lib/logger";
import { loadEffectivePrimaryShortcut } from "@/lib/primary-shortcut";
import { useTauriEvent } from "@/hooks/useTauriEvent";
import { isMacOS } from "@/lib/platform";
import { useWritingSettings } from "@/state/writingSettings";
import type { AppSettings, FirstWeekProgress, SpeechModelEngine } from "@/types";
import type { PolishReadiness } from "@/lib/polish-ready";

const log = createLogger("first-week");
const computer = isMacOS ? "Mac" : "PC";

interface CardCopy {
  title: string;
  needs?: string;
  action: string;
}

function firstWeekCopy(id: FirstWeekCardId, accessibilityMissing: boolean, polishReady: PolishReadiness | null): CardCopy {
  switch (id) {
    case "hold":
      return { title: "Hold to talk", action: "Turn on" };
    case "dictionary":
      return { title: "Teach it your words", action: "Open Dictionary" };
    case "polish":
      return { title: "Polish: removes ums and fixes punctuation", needs: polishReady === "needs_provider" ? "Needs a provider" : polishReady === "turn_on" ? "Turn on first" : undefined, action: "Set up Polish" };
    case "voice_commands":
      return {
        title: "Say “scratch that” to undo a sentence",
        needs: accessibilityMissing ? "Needs Accessibility" : undefined,
        action: "Turn on",
      };
    case "realtime":
      return { title: "Watch the words appear", action: "Turn on" };
    case "file":
      return { title: "Transcribe a file", action: "Choose a file" };
    case "share":
      return { title: `Share this ${computer}`, needs: "Needs a second computer", action: "Set up sharing" };
  }
}

/** One quiet line for the first week. Mounted through the whole week, card or not, so days are counted. */
export function FirstWeekStrip({ sourceReady, polishOn, polishReady, dictionaryEmpty, holdToTalk, onNavigate, onNavigateSettingsPane }: {
  sourceReady: boolean;
  polishOn: boolean | null;
  polishReady: PolishReadiness | null;
  dictionaryEmpty: boolean | null;
  holdToTalk: boolean | null;
  onNavigate?: (screen: ScreenId) => void;
  onNavigateSettingsPane?: (pane: SettingsPane) => void;
}) {
  const { settings, refreshSettings } = useSettings();
  const readiness = useReadiness();
  const writing = useWritingSettings((state) => state.settings);
  const writingLoaded = useWritingSettings((state) => state.loaded);
  const updateWriting = useWritingSettings((state) => state.update);
  const flushWriting = useWritingSettings((state) => state.flush);
  const engine: SpeechModelEngine = settings?.current_model_engine ?? "whisper";
  const realtime = useRealtimeWords(engine, settings?.current_model ?? "");
  const { changeRecordingMode } = useRecordingHotkey();
  const [sharingOn, setSharingOn] = useState<boolean | null>(null);
  const [busy, setBusy] = useState(false);
  const [today, setToday] = useState(() => ({ date: localDate(new Date()) }));
  const saving = useRef(false);
  const progress = settings?.first_week;

  const saveProgress = useCallback(async (next: FirstWeekProgress) => {
    await invoke("set_first_week_progress", { progress: next });
    await refreshSettings();
  }, [refreshSettings]);

  // The main window hides instead of unmounting, so check the date again whenever it comes back.
  useEffect(() => {
    const recheck = () => { if (document.visibilityState === "visible") setToday({ date: localDate(new Date()) }); };
    window.addEventListener("focus", recheck);
    document.addEventListener("visibilitychange", recheck);
    return () => {
      window.removeEventListener("focus", recheck);
      document.removeEventListener("visibilitychange", recheck);
    };
  }, []);

  useEffect(() => {
    if (!progress || saving.current) return;
    const next = advanceFirstWeek(progress, today.date);
    if (!next) return;
    saving.current = true;
    void saveProgress(next)
      .catch(() => log.warn("Couldn't save first-week progress"))
      .finally(() => { saving.current = false; });
  }, [progress, today, saveProgress]);

  const refreshSharing = useCallback(() => invoke<SharingStatus>("get_sharing_status")
    .then((status) => setSharingOn(status.enabled))
    .catch(() => setSharingOn(null)), []);
  useEffect(() => { void refreshSharing(); }, [refreshSharing]);
  useTauriEvent("sharing-status-changed", () => refreshSharing());

  const id = firstWeekCard(progress, {
    licenseValid: readiness.licenseStatus === null ? null : readiness.licenseValid,
    holdToTalk,
    dictionaryEmpty,
    polishOn,
    voiceCommandsOn: writingLoaded ? writing.editing_commands : null,
    sourceReady,
    streams: realtime.streams,
    realtimeOn: realtime.realtimeOn,
    canShareThisComputer: readiness.remoteSelected ? false : isShareableEngine(engine) && readiness.selectedModelAvailable === true,
    sharingOn,
  });
  if (!id || !progress) return null;
  const copy = firstWeekCopy(id, isMacOS && readiness.hasAccessibilityPermission === false, polishReady);

  const retire = () => saveProgress(retireFirstWeekCard(progress, id)).catch(() => log.warn("Couldn't save first-week progress"));
  // Turning a feature on only retires the card once the change actually stuck; the helpers report their own errors.
  const turnOn = async (): Promise<boolean> => {
    switch (id) {
      case "hold":
        await changeRecordingMode("push_to_talk");
        return (await loadEffectivePrimaryShortcut()).mode === "hold";
      case "voice_commands":
        updateWriting({ editing_commands: true });
        await flushWriting();
        return useWritingSettings.getState().settings.editing_commands;
      case "realtime":
        await realtime.setRealtime(true);
        return (await invoke<AppSettings>("get_settings")).transcription_mode === "live_preview";
      default:
        return true;
    }
  };
  const act = async () => {
    setBusy(true);
    try {
      const done = await turnOn().catch(() => false);
      if (id === "share") onNavigateSettingsPane?.("network");
      else onNavigate?.(({ hold: "recording", dictionary: "dictionary", polish: "polish", voice_commands: "recording", realtime: "transcription", file: "audio" } as const)[id]);
      if (done) await retire();
    } finally {
      setBusy(false);
    }
  };

  const day = Math.min(progress.day, FIRST_WEEK_LENGTH);
  return (
    <section aria-label="Your first week" data-first-week-card={id} className="flex shrink-0 items-center gap-3 rounded-[10px] border border-border bg-card py-1 pr-1.5 pl-3.5">
      <p className="shrink-0 font-mono text-[11.5px] text-sage">Day {day} of {FIRST_WEEK_LENGTH}</p>
      <div role="progressbar" aria-label="First week" aria-valuenow={day} aria-valuemin={0} aria-valuemax={FIRST_WEEK_LENGTH} className="h-1 w-16 shrink-0 overflow-hidden rounded bg-muted">
        <div className="h-full rounded bg-sage" style={{ width: `${(day / FIRST_WEEK_LENGTH) * 100}%` }} />
      </div>
      <p className="min-w-0 flex-1 truncate text-[13px] font-medium text-foreground">
        {copy.title}
        {copy.needs ? <span className="font-normal text-muted-foreground"> · {copy.needs}</span> : null}
      </p>
      <Button variant="outline" size="sm" disabled={busy} onClick={() => void act()}>{copy.action}</Button>
      <Button variant="ghost" size="icon-sm" className="text-muted-foreground" aria-label={`Hide “${copy.title}”`} onClick={() => void retire()}>
        <X className="size-4" />
      </Button>
    </section>
  );
}
