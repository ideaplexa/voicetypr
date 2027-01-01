import { GetHelpButton } from "@/components/onboarding/GetHelp";
import { HotkeyInput, type BareModifierSpec } from "@/components/HotkeyInput";
import { OnboardingPanel, StepFooter } from "@/components/onboarding/OnboardingChrome";
import { formatBareModifierLabel } from "@/components/onboarding/onboardingTypes";
import { Button } from "@/components/settings/SettingsButton";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Switch } from "@/components/settings/SettingsSwitch";
import {
  formatSuggestedShortcut,
  loneModifierShortcut,
  RECORDING_CAPTURE_RULES,
  useRecordingShortcutVerdict,
} from "@/hooks/useRecordingShortcutVerdict";
import type { RecordingShortcut } from "@/types/shortcuts";
import { AlertCircle, Info, Keyboard } from "lucide-react";

export function HotkeyStep({
  hotkey,
  holdToTalk,
  capturedBareModifier,
  onHotkeyChange,
  onEditingChange,
  onBareModifier,
  onHoldToTalkChange,
  onBack,
  onNext,
  nextDisabled,
  saving,
}: {
  hotkey: string;
  holdToTalk: boolean;
  capturedBareModifier: BareModifierSpec | null;
  onHotkeyChange: (value: string) => void;
  onEditingChange: (editing: boolean) => void;
  onBareModifier: (spec: BareModifierSpec) => void;
  onHoldToTalkChange: (checked: boolean) => void;
  onBack: () => void;
  onNext: () => void | Promise<void>;
  nextDisabled: boolean;
  /** While a shortcut save runs, nothing on the step can change what it writes. */
  saving: boolean;
}) {
  const candidate: RecordingShortcut | null = capturedBareModifier
    ? loneModifierShortcut(capturedBareModifier, holdToTalk)
    : hotkey
      ? { kind: "combo", shortcut: hotkey }
      : null;
  const verdict = useRecordingShortcutVerdict(candidate);
  const refusal = verdict?.ok === false ? verdict : null;
  return (
    <OnboardingPanel
      title="Pick your shortcut and how it works"
      description="It starts dictation in every app. You can change both later in Recording."
      footer={
        <StepFooter
          onBack={onBack}
          onNext={onNext}
          nextDisabled={nextDisabled || (candidate !== null && verdict?.ok !== true)}
          nextLabel="Save shortcut"
        />
      }
    >
      <Card className="mx-auto w-full max-w-xl rounded-[14px] border border-border bg-card">
        <CardHeader>
          <CardTitle className="flex items-center gap-2.5">
            <span className="flex size-8 items-center justify-center rounded-lg bg-sage-bg text-sage">
              <Keyboard className="size-4" />
            </span>
            Recording shortcut
          </CardTitle>
          <CardDescription>Press Esc twice to cancel a recording.</CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-4">
          <fieldset disabled={saving} className="min-w-0">
            <HotkeyInput
              value={hotkey}
              onChange={onHotkeyChange}
              onEditingChange={onEditingChange}
              onBareModifier={onBareModifier}
              validationRules={RECORDING_CAPTURE_RULES}
              placeholder={
                capturedBareModifier
                  ? holdToTalk
                    ? `Hold ${formatBareModifierLabel(capturedBareModifier)} · push-to-talk`
                    : `Tap ${formatBareModifierLabel(capturedBareModifier)} · toggle on/off`
                  : undefined
              }
            />
          </fieldset>
          {refusal ? (
            <Alert variant="destructive">
              <AlertCircle className="size-4" />
              <AlertTitle>This shortcut can’t be saved</AlertTitle>
              <AlertDescription>
                {refusal.message}
                {refusal.suggested ? (
                  <Button
                    variant="outline"
                    size="sm"
                    className="mt-2"
                    disabled={saving}
                    onClick={() => onHotkeyChange(refusal.suggested ?? "")}
                  >
                    Use {formatSuggestedShortcut(refusal.suggested)}
                  </Button>
                ) : null}
                <GetHelpButton problem="shortcut" />
              </AlertDescription>
            </Alert>
          ) : capturedBareModifier ? (
            holdToTalk ? (
              <Alert>
                <Info className="size-4" />
                <AlertTitle>Hold to talk</AlertTitle>
                <AlertDescription>
                  Hold {formatBareModifierLabel(capturedBareModifier)} anywhere to start recording —
                  release to stop.
                </AlertDescription>
              </Alert>
            ) : (
              <Alert>
                <Info className="size-4" />
                <AlertTitle>Tap to toggle on/off</AlertTitle>
                <AlertDescription>
                  Tap {formatBareModifierLabel(capturedBareModifier)} to start recording, tap again
                  to stop.
                </AlertDescription>
              </Alert>
            )
          ) : null}
          <div className="flex items-center gap-3">
            <Switch id="hold-to-talk" checked={holdToTalk} disabled={saving} onCheckedChange={onHoldToTalkChange} />
            <label htmlFor="hold-to-talk" className="text-sm cursor-pointer select-none">
              Hold to talk
            </label>
          </div>
        </CardContent>
      </Card>
    </OnboardingPanel>
  );
}
