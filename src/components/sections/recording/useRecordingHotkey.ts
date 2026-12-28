import type { BareModifierSpec } from "@/components/HotkeyInput";
import { useSettings } from "@/contexts/SettingsContext";
import { createLogger } from "@/lib/logger";
import { loadEffectivePrimaryShortcut, type EffectivePrimaryShortcut } from "@/lib/primary-shortcut";
import { shortcutSaveProblem, shortcutSaveReason, type ShortcutSaveProblem } from "@/lib/shortcut-save-problem";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState } from "react";
import { toast } from "sonner";

import type { RecordingMode } from "@/types";

const log = createLogger("recording-settings");

/** Puts the primary shortcut as it is now (from the backend, not a screen's copy) in `mode`. */
async function saveRecordingMode(mode: RecordingMode, current: EffectivePrimaryShortcut) {
  const modifier = current.binding?.modifier;
  const request = modifier
    ? { kind: "bare_modifier", value: `${modifier.modifier}:${modifier.side}` }
    : current.hotkey
      ? { kind: "combo", value: current.hotkey }
      : null;
  if (!request) return null;
  return invoke<EffectivePrimaryShortcut>("set_primary_recording_shortcut", {
    request: { ...request, mode: mode === "push_to_talk" ? "hold" : mode },
  });
}

/**
 * Reports a failed mode change. Its Try again outlives the screen that made
 * it (Home's first-week card opens Recording), so it reads the primary again
 * when pressed rather than reusing the one the failed attempt saw.
 */
function reportModeProblem(mode: RecordingMode, error: unknown, refreshSettings: () => Promise<void>) {
  const retry = async () => {
    shortcutSaveProblem.clear();
    try {
      await saveRecordingMode(mode, await loadEffectivePrimaryShortcut());
      await refreshSettings();
    } catch (next) {
      log.error("Failed to update recording mode");
      reportModeProblem(mode, next, refreshSettings);
    }
  };
  shortcutSaveProblem.report({ reason: shortcutSaveReason(error), retry: () => void retry() });
}

export function useRecordingHotkey() {
  const { settings, refreshSettings } = useSettings();
  const [effective, setEffective] = useState<EffectivePrimaryShortcut | null>(null);
  const [isEditingHotkey, setIsEditingHotkey] = useState(false);
  const [pendingHotkey, setPendingHotkey] = useState("");
  const [pendingBareModifier, setPendingBareModifier] = useState<BareModifierSpec | null>(null);
  const [holdToTalk, setHoldToTalk] = useState(false);
  const [modeEdited, setModeEdited] = useState(false);

  const refreshPrimary = useCallback(async () => {
    const result = await loadEffectivePrimaryShortcut();
    setEffective(result);
    return result;
  }, []);
  // Tray writes refresh SettingsContext even when only recording_mode changes.
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    const refresh = () => {
      void loadEffectivePrimaryShortcut()
        .then((result) => { if (!cancelled) setEffective(result); })
        .catch(() => undefined);
    };
    refresh();
    void listen("shortcut-settings-changed", refresh).then((dispose) => {
      if (cancelled) dispose(); else unlisten = dispose;
    }).catch(() => undefined);
    return () => { cancelled = true; unlisten?.(); };
  }, [settings?.hotkey, settings?.recording_mode]);

  const startEditing = () => {
    if (!settings) return;
    if (!effective) void refreshPrimary().then((current) => setHoldToTalk(current.mode === "hold")).catch(() => undefined);
    setPendingHotkey(effective?.binding ? "" : settings.hotkey || "");
    setPendingBareModifier(null);
    setHoldToTalk(effective?.mode === "hold");
    setModeEdited(false);
    setIsEditingHotkey(true);
  };
  const handleCancelHotkey = () => {
    shortcutSaveProblem.clear();
    setIsEditingHotkey(false);
    setPendingHotkey("");
    setPendingBareModifier(null);
  };
  const setPrimary = async (kind: "combo" | "bare_modifier", value: string, mode: EffectivePrimaryShortcut["mode"]) => {
    const result = await invoke<EffectivePrimaryShortcut>("set_primary_recording_shortcut", {
      request: { kind, value, mode },
    });
    setEffective(result);
    await refreshSettings();
  };
  const changeRecordingMode = async (mode: RecordingMode) => {
    if (!settings) return;
    shortcutSaveProblem.clear();
    try {
      const result = await saveRecordingMode(mode, effective ?? await refreshPrimary());
      if (result) {
        setEffective(result);
        await refreshSettings();
      }
    } catch (error) {
      log.error("Failed to update recording mode");
      reportModeProblem(mode, error, refreshSettings);
    }
  };
  const editorProblem = useRef<ShortcutSaveProblem | null>(null);
  const mounted = useRef(true);
  // A failed key save belongs to this editor: when it goes, so does its notice,
  // so Try again never saves a key from an editor that is no longer open.
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      if (editorProblem.current && shortcutSaveProblem.get() === editorProblem.current) shortcutSaveProblem.clear();
    };
  }, []);
  const handleSaveHotkey = async () => {
    if (!settings || (!pendingHotkey && !pendingBareModifier)) return;
    shortcutSaveProblem.clear();
    try {
      if (pendingBareModifier) {
        const current = effective ?? await refreshPrimary();
        await setPrimary("bare_modifier", `${pendingBareModifier.modifier}:${pendingBareModifier.side}`, modeEdited ? (holdToTalk ? "hold" : "toggle") : current.mode);
      } else {
        // The backend captures the real primary and its mode before any write.
        const current = effective ?? await refreshPrimary();
        await setPrimary("combo", pendingHotkey, current.mode);
      }
      setIsEditingHotkey(false);
      setPendingHotkey("");
      setPendingBareModifier(null);
      toast.success("Hotkey updated successfully!");
    } catch (error) {
      log.error("Failed to update hotkey");
      const reason = shortcutSaveReason(error);
      if (!mounted.current) {
        // The editor closed while this save ran: say it didn't happen, with
        // nothing that could save the closed editor's key later.
        shortcutSaveProblem.report({ reason, action: "Got it", retry: () => shortcutSaveProblem.clear() });
        return;
      }
      // Try again saves what the editor holds then, which may be a key typed since.
      const problem = { reason, retry: () => void latestSave.current() };
      editorProblem.current = problem;
      shortcutSaveProblem.report(problem);
    }
  };
  const latestSave = useRef(handleSaveHotkey);
  useEffect(() => {
    latestSave.current = handleSaveHotkey;
  });

  const pendingMode: EffectivePrimaryShortcut["mode"] = modeEdited
    ? (holdToTalk ? "hold" : "toggle")
    : effective?.mode ?? "toggle";
  return {
    effective,
    nativeBinding: effective?.binding ?? null,
    isEditingHotkey, pendingHotkey, setPendingHotkey,
    pendingBareModifier, setPendingBareModifier,
    pendingMode,
    holdToTalk, setHoldToTalk: (value: boolean) => { setHoldToTalk(value); setModeEdited(true); }, startEditing,
    handleCancelHotkey, handleSaveHotkey, changeRecordingMode,
  };
}
