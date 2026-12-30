import type { BareModifierSpec } from "@/components/HotkeyInput";
import { formatBareModifierLabel } from "@/components/onboarding/onboardingTypes";
import { ShortcutRefused, describeSaveError } from "@/components/onboarding/onboardingErrors";
import { useSettings } from "@/contexts/SettingsContext";
import { loneModifierShortcut } from "@/hooks/useRecordingShortcutVerdict";
import { createLogger } from "@/lib/logger";
import { isMacOS } from "@/lib/platform";
import {
  loadEffectivePrimaryShortcut,
  type EffectivePrimaryShortcut,
} from "@/lib/primary-shortcut";
import { findActivePrimaryBinding } from "@/lib/shortcut-display";
import { shortcutKeyCaps } from "@/lib/shortcut-key-caps";
import type { RecordingShortcutVerdict, ShortcutSettings } from "@/types/shortcuts";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";

const log = createLogger("onboarding");

// Matches the backend default (FALLBACK_PRIMARY in commands/shortcuts.rs).
const defaultHotkey = () => (isMacOS ? "Alt+Space" : "Control+Space");

export function useOnboardingShortcut({
  setStepError,
  advanceFromShortcut,
}: {
  setStepError: (message: string | null) => void;
  advanceFromShortcut: () => void;
}) {
  const { settings, updateSettings, adoptSaved } = useSettings();
  const [hotkey, setHotkey] = useState(() => settings?.hotkey || "");
  const [isEditingHotkey, setIsEditingHotkey] = useState(false);
  const [capturedBareModifier, setCapturedBareModifier] = useState<BareModifierSpec | null>(null);
  const [selectedMode, setSelectedMode] = useState<EffectivePrimaryShortcut["mode"]>();
  const mode = selectedMode ?? (settings?.recording_mode === "push_to_talk" ? "hold" : settings?.recording_mode ?? "toggle");
  const holdToTalk = mode === "hold";
  const setHoldToTalk = (hold: boolean) => setSelectedMode(hold ? "hold" : "toggle");
  const [hotkeyHydrated, setHotkeyHydrated] = useState(() => Boolean(settings?.hotkey));
  const [previousSettings, setPreviousSettings] = useState(settings);

  // Mirror a hotkey that arrives with settings during render rather than
  // synchronously updating state from the settings effect below.
  if (settings !== previousSettings) {
    setPreviousSettings(settings);
    if (settings?.hotkey && !hotkeyHydrated) {
      setHotkey(settings.hotkey);
      setCapturedBareModifier(null);
      setHotkeyHydrated(true);
    }
  }

  useEffect(() => {
    if (!settings || hotkeyHydrated) return;
    let cancelled = false;
    void invoke<ShortcutSettings>("get_shortcut_settings")
      .then((shortcutSettings) => {
        if (cancelled) return;
        const primary = findActivePrimaryBinding(shortcutSettings.bindings);
        if (primary?.modifier) {
          setCapturedBareModifier(primary.modifier);
          setHotkey("");
          if (settings.recording_mode !== "hybrid") setSelectedMode(primary.action === "hold_to_record" ? "hold" : "toggle");
        } else {
          setHotkey(defaultHotkey());
        }
        setHotkeyHydrated(true);
      })
      .catch((error) => {
        if (cancelled) return;
        log.error("[OnboardingDesktop] Failed to restore configured hotkey:", error);
        setHotkey(defaultHotkey());
        setHotkeyHydrated(true);
      });
    return () => {
      cancelled = true;
    };
  }, [settings, hotkeyHydrated]);

  const saveHotkeySettings = async () => {
    const currentSettings = await invoke<ShortcutSettings>("get_shortcut_settings");
    const savedPrimary = findActivePrimaryBinding(currentSettings?.bindings ?? []);
    // The user's own saved shortcut is kept as it is, even one the rule now refuses.
    const keptPrimary =
      capturedBareModifier &&
      savedPrimary?.modifier?.modifier === capturedBareModifier.modifier &&
      savedPrimary.modifier.side === capturedBareModifier.side &&
      (savedPrimary.action === "hold_to_record") === (mode !== "toggle")
        ? savedPrimary
        : null;
    const keptCombo = !capturedBareModifier && hotkey === settings?.hotkey;
    // Ask the rule before any write, so a refused shortcut never clears the working one.
    if ((capturedBareModifier || hotkey) && !keptPrimary && !keptCombo) {
      const verdict = await invoke<RecordingShortcutVerdict>("check_recording_shortcut", {
        shortcut: capturedBareModifier
          ? loneModifierShortcut(capturedBareModifier, mode !== "toggle")
          : { kind: "combo", shortcut: hotkey },
      });
      if (!verdict.ok) throw new ShortcutRefused(verdict.message);
    }
    // A kept shortcut is not written again, so one the rule now refuses keeps
    // working; only a stale saved mode is brought in line with it.
    if ((keptPrimary && !settings?.hotkey) || keptCombo) {
      const savedMode = holdToTalk ? "push_to_talk" : mode === "hybrid" ? "hybrid" : "toggle";
      if (settings?.recording_mode !== savedMode) await updateSettings({ recording_mode: savedMode });
      return;
    }
    if (capturedBareModifier) {
      await writePrimaryShortcut(
        "bare_modifier",
        `${capturedBareModifier.modifier}:${capturedBareModifier.side}`,
      );
    } else if (hotkey) {
      await writePrimaryShortcut("combo", hotkey);
    }
  };

  // One native write for keys, rows and mode together, so a refused or failed
  // save leaves the shortcut exactly as it was.
  const writePrimaryShortcut = async (
    kind: "combo" | "bare_modifier",
    value: string,
  ) => {
    const saved = await invoke<EffectivePrimaryShortcut>("set_primary_recording_shortcut", {
      request: { kind, value, mode },
    });
    // The writer's answer is what was saved, so later settings saves carry it.
    adoptSaved?.({
      hotkey: saved.hotkey ?? "",
      recording_mode: saved.mode === "hold" ? "push_to_talk" : saved.mode,
    });
  };

  /** Saves the shortcut on screen; on failure the step shows why and how to go on. */
  const saveShortcut = async () => {
    const before = await loadEffectivePrimaryShortcut().catch(() => null);
    try {
      await saveHotkeySettings();
    } catch (error) {
      const { kind, message } = describeSaveError(error);
      log.error(`Shortcut save failed (${kind})`);
      setStepError(await afterFailedShortcutSave(message, before));
      return false;
    }
    setStepError(null);
    return true;
  };

  // A save can fail part-way, so the step reads back the shortcut that records
  // now and says it wasn't changed only when it is the one from before the save.
  const afterFailedShortcutSave = async (
    reason: string,
    before: EffectivePrimaryShortcut | null,
  ) => {
    const after = await loadEffectivePrimaryShortcut().catch(() => null);
    const describe = (primary: EffectivePrimaryShortcut | null) => {
      const modifier = primary?.binding?.modifier;
      const keys = modifier
        ? formatBareModifierLabel(modifier)
        : shortcutKeyCaps(primary?.hotkey, isMacOS ? "darwin" : "windows").join(" + ");
      return keys && `${keys}${primary?.mode === "hold" ? " (hold to talk)" : ""}`;
    };
    const label = describe(after);
    if (!label) return reason;
    return describe(before) === label
      ? `${reason} Your shortcut wasn’t changed: Voicetypr still records with ${label}.`
      : `${reason} Voicetypr now records with ${label}.`;
  };

  // With no saved shortcut the trigger engine binds this default anyway
  // (FALLBACK_PRIMARY), so it is saved explicitly and every screen shows the
  // shortcut that actually works. Only the keys change: Hold to talk stays as the
  // user set it. Resolves to whether it was saved.
  const chooseDefaultShortcut = async () => {
    const fallback = defaultHotkey();
    let saved = "";
    try {
      await writePrimaryShortcut("combo", fallback);
      saved = fallback;
    } catch (error) {
      // Still move on: a broken save never traps the user on this step; the next screen says so.
      log.error(`Saving the default shortcut failed (${describeSaveError(error).kind})`);
    }
    setHotkeyHydrated(true);
    if (saved) {
      setHotkey(saved);
      setCapturedBareModifier(null);
    } else {
      // Show what the engine binds now, key and mode, as it resolves them.
      try {
        const effective = await loadEffectivePrimaryShortcut();
        if (!effective.hotkey && effective.binding?.modifier) {
          setCapturedBareModifier(effective.binding.modifier);
          setHotkey("");
        } else {
          setCapturedBareModifier(null);
          setHotkey(effective.hotkey || fallback);
        }
        setSelectedMode(effective.mode);
      } catch {
        setCapturedBareModifier(null);
        setHotkey(fallback);
        setHoldToTalk(false);
      }
    }
    setStepError(null);
    // A late answer never undoes the user going Back meanwhile.
    advanceFromShortcut();
    return Boolean(saved);
  };

  return {
    hotkey,
    holdToTalk,
    /** Set for a user who already dictates with Tap or hold, so setup shows it and keeps it. */
    tapOrHold: mode === "hybrid" || settings?.recording_mode === "hybrid"
      ? { on: mode === "hybrid", onSelect: () => setSelectedMode("hybrid") }
      : null,
    capturedBareModifier,
    isEditingHotkey,
    onHotkeyChange: (value: string) => {
      setHotkeyHydrated(true);
      setHotkey(value);
      setCapturedBareModifier(null);
    },
    onEditingChange: (editing: boolean) => {
      setIsEditingHotkey(editing);
      if (editing) setStepError(null);
    },
    onBareModifier: (spec: BareModifierSpec) => {
      setHotkeyHydrated(true);
      setCapturedBareModifier(spec);
      setHotkey("");
    },
    onHoldToTalkChange: setHoldToTalk,
    saveShortcut,
    chooseDefaultShortcut,
    defaultShortcut: defaultHotkey(),
  };
}
