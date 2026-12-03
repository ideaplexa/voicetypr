import type { ScreenId } from "@/components/navigation";
import type { OnboardingDesktopProps, Step } from "@/components/onboarding/onboardingTypes";
import { SETUP_STEPS, leaveSetupForLater } from "@/components/onboarding/setupSteps";
import type { useOnboardingDesktop } from "@/components/onboarding/useOnboardingDesktop";
import { useSettings } from "@/contexts/SettingsContext";
import { createLogger } from "@/lib/logger";
import { isMacOS } from "@/lib/platform";
import { useState } from "react";

const log = createLogger("onboarding");

/** What a skip left in place that the next screen says in one line. */
type SkipNote = "shortcut" | "shortcut-unsaved" | "no-engine" | "microphone-off";

/**
 * Skip for now, Skip this step and Finish later for every setup step, from
 * the step model in `setupSteps.ts`. Nothing here is step-specific beyond
 * applying the default each step declares.
 */
export function useSetupExits(
  flow: ReturnType<typeof useOnboardingDesktop>,
  { previewStep, onCompletionStart, onCompletionError, onComplete, onOpenAnyway }: Pick<OnboardingDesktopProps, "previewStep" | "onCompletionStart" | "onCompletionError" | "onComplete" | "onOpenAnyway">,
) {
  const { updateSettings } = useSettings();
  const [note, setNote] = useState<{ kind: SkipNote; on: Step } | null>(null);
  const [leaving, setLeaving] = useState(false);
  // The network route could not be cleared, so leaving needs the user's say-so.
  const [routeStuck, setRouteStuck] = useState(false);
  const { currentStep, local, preparation } = flow;
  const spec = SETUP_STEPS[currentStep];

  const skip = async () => {
    const step = currentStep;
    const next = SETUP_STEPS[step].skipTo ?? flow.after(step);
    const say = (kind: SkipNote) => setNote({ kind, on: next });
    // Nothing half-chosen stays behind a skip: no late key save or network
    // selection applies, and no other computer stays routed behind this one.
    const drop = async (thisComputer: boolean) => {
      try {
        await flow.dropEngineChoice({ thisComputer });
        return true;
      } catch {
        log.error("Clearing the network route on skip failed");
        flow.failStep("Voicetypr couldn’t switch dictation away from the other computer.");
        return false;
      }
    };
    switch (SETUP_STEPS[step].skip) {
      case undefined:
        return;
      case "this-computer":
        if (!(await drop(true))) return;
        break;
      case "no-engine": {
        if (!(flow.sourceType === "remote" && flow.sourceReady) && !(await drop(false))) return;
        const downloading = flow.sourceType === "local" && preparation.name !== null
          && local.downloadProgress[preparation.name] !== undefined && !local.downloadErrors[preparation.name];
        if (!flow.sourceReady && !downloading) say("no-engine");
        break;
      }
      case "ask-later":
        if (isMacOS && flow.permissions.microphone.status !== "granted") say("microphone-off");
        break;
      case "default-shortcut":
        flow.onEditingChange(false);
        // Saving the default moves on by itself, whatever the outcome.
        say((await flow.chooseDefaultShortcut()) ? "shortcut" : "shortcut-unsaved");
        return;
      case "keep":
      case "pass":
        break;
    }
    flow.goTo(next);
  };

  /** Leaves setup for the app; Home's row reopens it on the step it remembers. */
  const finishLater = async ({ keepRoute = false }: { keepRoute?: boolean } = {}) => {
    const open: ScreenId = "home";
    setLeaving(true);
    // Only a network computer the user chose stays routed when they leave.
    if (flow.sourceType !== "remote" && !keepRoute) {
      try {
        await flow.dropEngineChoice({ thisComputer: false });
      } catch {
        log.error("Clearing the network route before leaving setup failed");
        flow.failStep("Voicetypr couldn’t switch dictation away from the other computer.");
        setRouteStuck(true);
        setLeaving(false);
        return;
      }
    }
    setRouteStuck(false);
    if (!previewStep) leaveSetupForLater(currentStep);
    onCompletionStart?.(open);
    try {
      await updateSettings({ onboarding_completed: true }, { publishAfterSave: true });
      onComplete(open);
    } catch {
      onCompletionError?.();
      log.error("Leaving setup for later could not be saved");
      // Never held in setup: open the app for this session, setup shows again next launch.
      if (onOpenAnyway) onOpenAnyway();
      else flow.failStep("Voicetypr couldn’t leave setup.");
    } finally {
      setLeaving(false);
    }
  };

  /** The one line a skip left for this screen, written with the shortcut as it now is. */
  const noteText = (shortcut: string) => {
    if (!note || note.on !== currentStep) return null;
    switch (note.kind) {
      case "shortcut":
        return `Your shortcut is ${shortcut}. Change it any time in Settings → Shortcuts.`;
      case "shortcut-unsaved":
        return "Voicetypr couldn’t save or check a shortcut. Set one in Settings → Shortcuts.";
      case "no-engine":
        return "No model yet. Home shows it until you choose one.";
      case "microphone-off":
        return "The microphone is still off for Voicetypr. Home shows it until you allow it.";
    }
  };

  return {
    canSkip: spec.skip !== undefined,
    skip,
    // Done finishes setup; leaving it is offered only when finishing failed.
    canFinishLater: currentStep !== "done" || flow.stepError !== null,
    finishLater,
    /** Leaving needs the user's say-so because another computer stays routed. */
    routeStuck,
    leaving,
    noteText,
  };
}
