import { recordEvent } from "@/lib/observability";
import { HotkeyInput } from "@/components/HotkeyInput";
import { KeyCaps } from "@/components/KeyCaps";
import { MicrophoneSelection } from "@/components/MicrophoneSelection";
import { Button } from "@/components/settings/SettingsButton";
import { Switch } from "@/components/settings/SettingsSwitch";
import { Segmented, SettingsCard } from "@/components/settings/settings-ui";
import { useCanAutoInsert } from "@/contexts/ReadinessContext";
import { useSettings } from "@/contexts/SettingsContext";
import { createLogger } from "@/lib/logger";
import { isMacOS } from "@/lib/platform";
import { shortcutKeyCaps } from "@/lib/shortcut-key-caps";
import type { RecordingMode } from "@/types";
import { formatPrimaryHotkeyLabel } from "@/lib/shortcut-display";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  formatSuggestedShortcut,
  loneModifierShortcut,
  RECORDING_CAPTURE_RULES,
  useRecordingShortcutVerdict,
} from "@/hooks/useRecordingShortcutVerdict";
import { useEffect, useRef, useState } from "react";
import { AlertCircle, Check, X } from "lucide-react";
import { toast } from "sonner";
import { useRecordingHotkey } from "./useRecordingHotkey";
import { ShortcutStatusNotice } from "./ShortcutStatusNotice";
import { ShortcutSaveProblemNotice } from "./ShortcutSaveProblemNotice";
import { useShortcutSaveProblem } from "@/lib/shortcut-save-problem";

const log = createLogger("recording-settings");

const METER_SEGMENTS = 24;

const MODE_DESCRIPTIONS: Record<RecordingMode, string> = {
  push_to_talk: "Records while you hold the shortcut. Let go to finish.",
  toggle: "Press once to start, press again to finish.",
  hybrid: "Tap to start and tap again to finish, or hold and let go.",
};

/** Set once the user dismisses the notice about a saved shortcut the rule now refuses. */
export const SAVED_SHORTCUT_NOTICE_DISMISSED_KEY = "recording-shortcut-refused-notice-dismissed";

/**
 * Mic meter. Tells the backend it is mounted (so `audio-level` is emitted to the
 * main window only while visible) and paints segments from rAF via DOM refs,
 * never through React state, so a 60 Hz stream causes zero re-renders.
 */
export function MicLevelMeter() {
  const meterRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    let disposed = false;
    const unlisteners: Array<() => void> = [];
    let visible = false;
    let visibilityRevision = 0;
    let level = 0;
    let frame = 0;
    const paint = () => {
      frame = 0;
      const meter = meterRef.current;
      if (!meter || !visible || disposed) return;
      const lit = Math.round(level * METER_SEGMENTS);
      meter.setAttribute("aria-valuenow", String(Math.round(level * 100)));
      Array.from(meter.children).forEach((segment, index) => {
        segment.classList.toggle("bg-sage", index < lit);
        segment.classList.toggle("bg-muted", index >= lit);
      });
    };
    const setVisible = (next: boolean) => {
      if (disposed) return;
      visible = next;
      if (!visible && frame) {
        cancelAnimationFrame(frame);
        frame = 0;
      }
      void invoke("set_audio_meter_active", { active: visible }).catch(() => undefined);
    };
    const retainListener = (fn: () => void) => {
      if (disposed) fn();
      else unlisteners.push(fn);
    };
    // Subscribe before querying native visibility; late snapshots cannot undo hide/show.
    void listen<boolean>("main-window-visibility-changed", (event) => {
      visibilityRevision++;
      setVisible(event.payload);
    }).then((fn) => {
      retainListener(fn);
      const revision = visibilityRevision;
      if (!disposed) {
        void getCurrentWindow().isVisible().then((next) => {
          if (revision === visibilityRevision) setVisible(next);
        }).catch(() => undefined);
      }
    }).catch(() => undefined);
    void listen<number | { level: number }>("audio-level", (event) => {
      const raw = typeof event.payload === "number" ? event.payload : event.payload.level;
      level = Math.max(0, Math.min(1, raw));
      if (visible && !disposed && !frame) frame = requestAnimationFrame(paint);
    })
      .then(retainListener)
      .catch(() => undefined);
    return () => {
      disposed = true;
      if (frame) cancelAnimationFrame(frame);
      unlisteners.forEach((unlisten) => unlisten());
      void invoke("set_audio_meter_active", { active: false }).catch(() => undefined);
    };
  }, []);
  return (
    <div
      ref={meterRef}
      className="mt-3 flex h-[18px] items-center gap-[3px]"
      role="meter"
      aria-label="Microphone level"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={0}
    >
      {Array.from({ length: METER_SEGMENTS }, (_, index) => (
        <span key={index} className="h-2 flex-1 rounded-sm bg-muted" />
      ))}
    </div>
  );
}

export function CaptureControlsCard() {
  const { settings, refreshSettings } = useSettings();
  const canAutoInsert = useCanAutoInsert();
  const [recording, setRecording] = useState(false);
  useEffect(() => {
    let disposed = false;
    const unlisteners: Array<() => void> = [];
    void invoke<{ state: string }>("get_current_recording_state")
      .then((current) => {
        if (!disposed) setRecording(current.state === "recording");
      })
      .catch(() => undefined);
    void listen<{ state: string }>("recording-state-changed", (event) => {
      if (!disposed) {
        setRecording(event.payload.state === "recording");
      }
    })
      .then((unlisten) => {
        if (disposed) unlisten();
        else unlisteners.push(unlisten);
      })
      .catch(() => undefined);
    return () => {
      disposed = true;
      unlisteners.forEach((unlisten) => unlisten());
    };
  }, []);
  const {
    effective,
    nativeBinding,
    isEditingHotkey,
    pendingHotkey,
    setPendingHotkey,
    pendingBareModifier,
    setPendingBareModifier,
    pendingMode,
    holdToTalk,
    setHoldToTalk,
    startEditing,
    handleCancelHotkey,
    handleSaveHotkey,
    changeRecordingMode,
  } = useRecordingHotkey();
  // Closing the editor removes the control that had focus; Change takes it back.
  const changeRef = useRef<HTMLButtonElement>(null);
  const wasEditing = useRef(false);
  useEffect(() => {
    if (wasEditing.current && !isEditingHotkey) changeRef.current?.focus();
    wasEditing.current = isEditingHotkey;
  }, [isEditingHotkey]);
  const saveProblem = useShortcutSaveProblem();
  const pendingVerdict = useRecordingShortcutVerdict(
    !isEditingHotkey
      ? null
      : pendingBareModifier
        ? loneModifierShortcut(pendingBareModifier, pendingMode !== "toggle")
        : pendingHotkey
          ? { kind: "combo", shortcut: pendingHotkey }
          : null,
  );
  const pendingRefusal = pendingVerdict?.ok === false ? pendingVerdict : null;
  const savedModifier = nativeBinding?.modifier;
  const savedVerdict = useRecordingShortcutVerdict(
    savedModifier
      ? loneModifierShortcut(savedModifier, nativeBinding?.trigger_kind === "modifier_hold")
      : null,
  );
  const [noticeDismissed, setNoticeDismissed] = useState(
    () => localStorage.getItem(SAVED_SHORTCUT_NOTICE_DISMISSED_KEY) === "true",
  );
  const [saveError, setSaveError] = useState<string | null>(null);
  const savedRefused = savedVerdict?.ok === false && savedVerdict.suggested ? savedVerdict : null;
  const savedRefusal = noticeDismissed ? null : savedRefused;
  const dismissNotice = () => {
    localStorage.setItem(SAVED_SHORTCUT_NOTICE_DISMISSED_KEY, "true");
    setNoticeDismissed(true);
  };
  const saveSuggested = async (suggested: string, mode: "hold" | "toggle" | "hybrid") => {
    try {
      await invoke("set_primary_recording_shortcut", {
        request: { kind: "combo", value: suggested, mode },
      });
    } catch (error) {
      log.error("Failed to save the default shortcut");
      setSaveError(error instanceof Error ? error.message : String(error));
      return false;
    }
    setSaveError(null);
    await refreshSettings();
    return true;
  };
  if (!settings) return null;
  const hotkey = effective?.hotkey ?? (effective ? undefined : settings.hotkey);
  const label = !effective && !settings.hotkey ? "Loading shortcut…" : formatPrimaryHotkeyLabel(nativeBinding, hotkey ?? undefined, effective?.mode);
  const recordingMode: RecordingMode =
    effective?.mode === "hold" ? "push_to_talk" : effective?.mode ?? settings.recording_mode ?? "toggle";
  const caps = hotkey
    ? shortcutKeyCaps(hotkey, isMacOS ? "darwin" : "windows")
    : [label];
  return (
    <SettingsCard compact title="Start talking" className="px-5 py-2">
      <div className="divide-y divide-border">
        <div className="py-4">
          <div className="flex flex-wrap items-center justify-between gap-4">
            <div className="min-w-0">
              <h3 className="text-sm font-medium text-foreground">Shortcut</h3>
              <p className="mt-0.5 text-xs text-muted-foreground">Works in any app.</p>
            </div>
            {isEditingHotkey ? null : (
              <div className="flex items-center gap-3">
                <div
                  className="flex flex-wrap gap-1.5"
                  aria-label={`Current shortcut: ${label}`}
                >
                  <KeyCaps caps={caps} />
                </div>
                <Button ref={changeRef} size="sm" variant="ghost" className="text-sage" onClick={startEditing}>
                  Change
                </Button>
              </div>
            )}
          </div>
          {isEditingHotkey ? (
            <div className="mt-3 space-y-2 rounded-[10px] bg-muted px-[14px] py-3">
              <HotkeyInput
                inline
                onCancel={handleCancelHotkey}
                mode={pendingMode}
                value={pendingHotkey}
                onChange={(value) => {
                  setPendingHotkey(value);
                  setPendingBareModifier(null);
                }}
                validationRules={RECORDING_CAPTURE_RULES}
                onBareModifier={(spec) => {
                  setPendingBareModifier(spec);
                  setPendingHotkey("");
                }}
                placeholder="Press a key..."
              />
              {pendingBareModifier && pendingMode === "hybrid" ? (
                <p className="text-xs">Tap or hold</p>
              ) : pendingBareModifier ? (
                <label className="flex items-center gap-2 text-xs">
                  <Switch checked={holdToTalk} onCheckedChange={setHoldToTalk} id="hold-to-talk" />
                  Hold to talk (push-to-talk)
                </label>
              ) : null}
              {pendingRefusal ? (
                <div role="alert" className="space-y-2 text-xs text-destructive">
                  <p>{pendingRefusal.message}</p>
                  {saveError ? <p>{saveError}</p> : null}
                  {pendingRefusal.suggested ? (
                    <Button
                      size="sm"
                      variant="outline"
                      onClick={() =>
                        void saveSuggested(
                          pendingRefusal.suggested ?? "",
                          pendingMode,
                        ).then((saved) => {
                          if (saved) handleCancelHotkey();
                        })
                      }
                    >
                      Use {formatSuggestedShortcut(pendingRefusal.suggested)}
                    </Button>
                  ) : null}
                </div>
              ) : null}
              <div className="flex gap-2">
                <Button
                  size="sm"
                  onClick={handleSaveHotkey}
                  disabled={(!pendingHotkey && !pendingBareModifier) || pendingVerdict?.ok !== true}
                >
                  <Check className="size-3" />
                  Save
                </Button>
                <Button size="sm" variant="outline" onClick={handleCancelHotkey}>
                  <X className="size-3" />
                  Cancel
                </Button>
              </div>
            </div>
          ) : null}
          <ShortcutSaveProblemNotice problem={saveProblem} />
          {isEditingHotkey ? null : <ShortcutStatusNotice onChoose={startEditing} />}
          {savedRefusal && !isEditingHotkey ? (
            <div
              role="alert"
              className="mt-3 rounded-lg border border-warn/25 bg-warn-bg p-3 text-xs text-foreground"
            >
              <div className="flex items-start gap-2">
                <AlertCircle className="mt-0.5 size-4 shrink-0 text-warn" />
                <p className="flex-1">{savedRefusal.message}</p>
                <Button
                  size="icon-sm"
                  variant="ghost"
                  aria-label="Dismiss"
                  onClick={dismissNotice}
                >
                  <X className="size-3" />
                </Button>
              </div>
              {saveError ? <p className="mt-2 text-destructive">{saveError}</p> : null}
              <Button
                size="sm"
                variant="outline"
                className="mt-2"
                onClick={() =>
                  void saveSuggested(savedRefusal.suggested ?? "", effective?.mode ?? "toggle")
                }
              >
                Use {formatSuggestedShortcut(savedRefusal.suggested ?? "")}
              </Button>
            </div>
          ) : null}
          {!canAutoInsert && isMacOS ? (
            <div className="mt-3 rounded-lg border border-warn/25 bg-warn-bg p-3 text-xs text-foreground">
              <p className="flex items-center gap-2 font-medium">
                <AlertCircle className="size-4 text-warn" />
                Accessibility permission required
              </p>
              <p className="mt-1 text-muted-foreground">
                Voicetypr needs accessibility permission for global hotkeys and auto-insert.
              </p>
              <ol className="mt-2 list-decimal pl-4 text-muted-foreground">
                <li>Open System Settings</li>
                <li>Go to Privacy &amp; Security → Accessibility</li>
                <li>Add Voicetypr and enable it</li>
              </ol>
              <Button
                variant="ghost"
                size="sm"
                className="mt-1 px-0 text-sage"
                onClick={async () => {
                  try {
                    await invoke("open_accessibility_settings");
                  } catch (error) {
                    log.error("Failed to open accessibility settings:", error);
                    toast.error("Could not open settings. Please open System Settings manually.");
                  }
                }}
              >
                Open Accessibility Settings
              </Button>
            </div>
          ) : null}
        </div>
        <div className="flex min-h-[58px] flex-wrap items-center justify-between gap-4 py-3">
          <div className="min-w-0">
            <h3 className="text-sm font-medium text-foreground">Mode</h3>
            <p className="mt-0.5 text-xs text-muted-foreground">{MODE_DESCRIPTIONS[recordingMode]}</p>
          </div>
          <Segmented
            label="Recording mode"
            value={recordingMode}
            onValueChange={(value) => {
              if (savedRefused) {
                setNoticeDismissed(false);
                return;
              }
              void changeRecordingMode(value as RecordingMode);
            }}
            options={[
              { value: "push_to_talk", label: "Hold to talk" },
              { value: "toggle", label: "Toggle" },
              { value: "hybrid", label: "Tap or hold" },
            ]}
          />
        </div>
        <div className="flex min-h-[58px] flex-wrap items-center justify-between gap-4 py-3">
          <div className="min-w-0">
            <h3 className="text-sm font-medium text-foreground">Microphone</h3>
            <p className="mt-0.5 text-xs text-muted-foreground">
              Start a dictation to see the level.
            </p>
          </div>
          <div className="flex min-w-0 flex-1 items-center justify-end gap-4">
            <div className="hidden w-32 shrink-0 sm:block [&>div]:mt-0">
              {recording ? (
                <MicLevelMeter />
              ) : (
                <div aria-hidden="true" className="flex h-5 items-center gap-1">
                  {[10, 16, 22, 28, 22, 16, 10].map((height, index) => (
                    <span
                      key={index}
                      className="w-1 rounded-full bg-foreground/12"
                      style={{ height }}
                    />
                  ))}
                </div>
              )}
            </div>
            <MicrophoneSelection
              className="w-[220px]"
              value={settings.selected_microphone || undefined}
              onValueChange={async (deviceName) => {
                try {
                  await invoke("set_audio_device", { deviceName: deviceName || null });
                  recordEvent({ name: "quick_setting_changed", properties: { setting: "mic", source: "app" } });
                  toast.success(`Microphone changed to: ${deviceName || "Default"}`);
                } catch (error) {
                  log.error("Failed to set microphone:", error);
                  toast.error("Failed to change microphone");
                }
              }}
            />
          </div>
        </div>
      </div>
    </SettingsCard>
  );
}
