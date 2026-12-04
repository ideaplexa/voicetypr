import { HotkeyInput, type BareModifierSpec } from "@/components/HotkeyInput";
import {
  OnboardingPanel,
  StepErrorAlert,
  StepFooter,
} from "@/components/onboarding/OnboardingChrome";
import {
  DEFAULT_HOTKEY,
  formatBareModifierLabel,
  ONBOARDING_HOTKEY_VALIDATION,
  type HotkeyCheck,
} from "@/components/onboarding/onboardingTypes";
import { isWindows } from "@/lib/platform";
import { formatPrimaryHotkeyLabel } from "@/lib/shortcut-display";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Switch } from "@/components/ui/switch";
import { Check, Info, Keyboard } from "lucide-react";

export function HotkeyStep({
  hotkey,
  holdToTalk,
  capturedBareModifier,
  hotkeyCheck,
  onHotkeyChange,
  onEditingChange,
  onBareModifier,
  onHoldToTalkChange,
  saveError,
  saving,
  onContinueWithDefaultHotkey,
  onBack,
  onNext,
  nextDisabled,
}: {
  hotkey: string;
  holdToTalk: boolean;
  capturedBareModifier: BareModifierSpec | null;
  hotkeyCheck: HotkeyCheck;
  onHotkeyChange: (value: string) => void;
  onEditingChange: (editing: boolean) => void;
  onBareModifier: (spec: BareModifierSpec) => void;
  onHoldToTalkChange: (checked: boolean) => void;
  saveError: string | null;
  /** A hotkey is being saved; the step waits for it. */
  saving: boolean;
  onContinueWithDefaultHotkey: () => void;
  onBack: () => void;
  onNext: () => void | Promise<void>;
  nextDisabled: boolean;
}) {
  const defaultLabel = formatPrimaryHotkeyLabel(null, DEFAULT_HOTKEY);
  // The check never blocks and never swaps the shortcut: Continue keeps it.
  const nextLabel = hotkeyCheck === "off" ? "Save hotkey" : "Continue";
  return (
    <OnboardingPanel
      title="Pick your hotkey and recording mode"
      description="This is the system-wide shortcut for triggering Voicetypr. You can change both later in Settings."
      footer={
        <StepFooter
          onBack={onBack}
          backDisabled={saving}
          onNext={onNext}
          nextDisabled={nextDisabled || saving}
          nextLabel={nextLabel}
        />
      }
    >
      <Card className="mx-auto w-full max-w-xl rounded-2xl border border-border bg-card shadow-sm">
        <CardHeader>
          <CardTitle className="flex items-center gap-2.5">
            <span className="flex size-8 items-center justify-center rounded-lg bg-sage-bg text-sage">
              <Keyboard className="size-4" />
            </span>
            Recording hotkey
          </CardTitle>
          <CardDescription>Double tap Esc cancels an active recording.</CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-4">
          <fieldset disabled={saving} className="min-w-0">
            <HotkeyInput
              value={hotkey}
              onChange={onHotkeyChange}
              onEditingChange={onEditingChange}
              onBareModifier={onBareModifier}
              allowBareModifier={!isWindows}
              refuseBareModifier={isWindows}
              validationRules={ONBOARDING_HOTKEY_VALIDATION}
              placeholder={
                capturedBareModifier
                  ? holdToTalk
                    ? `Hold ${formatBareModifierLabel(capturedBareModifier)} · push-to-talk`
                    : `Tap ${formatBareModifierLabel(capturedBareModifier)} · toggle on/off`
                  : undefined
              }
            />
          </fieldset>
          {capturedBareModifier ? (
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
            <Switch
              id="hold-to-talk"
              checked={holdToTalk}
              disabled={saving}
              onCheckedChange={onHoldToTalkChange}
            />
            <label htmlFor="hold-to-talk" className="text-sm cursor-pointer select-none">
              Hold to talk (push-to-talk)
            </label>
          </div>
          {hotkeyCheck !== "off" && hotkeyCheck !== "arming" ? (
            <div
              role="status"
              aria-live="polite"
              className="flex items-center gap-2.5 rounded-lg bg-muted/50 px-3 py-2.5 text-sm"
            >
              {hotkeyCheck === "heard" ? (
                <>
                  <Check className="size-4 text-sage" />
                  <span className="font-medium text-foreground">Voicetypr heard it</span>
                </>
              ) : hotkeyCheck === "unavailable" ? (
                <>
                  <Info className="size-4 text-muted-foreground" />
                  <span className="text-foreground">
                    Voicetypr couldn't check the shortcut. Continue keeps it.
                  </span>
                </>
              ) : hotkeyCheck === "unheard" ? (
                <>
                  <Info className="size-4 text-muted-foreground" />
                  <span className="text-foreground">
                    Voicetypr hasn't heard it yet. Press it again, or pick another shortcut with the
                    pencil.
                  </span>
                </>
              ) : (
                <>
                  <Keyboard className="size-4 text-muted-foreground" />
                  <span className="text-foreground">Press it now to check</span>
                </>
              )}
            </div>
          ) : null}
          {saveError ? (
            <StepErrorAlert
              title={saveError}
              description="Pick another hotkey above, or continue with the default and change it later in Settings → Recording. If this keeps happening, use Report a problem below."
              actions={
                <Button
                  size="sm"
                  variant="outline"
                  disabled={saving}
                  onClick={onContinueWithDefaultHotkey}
                >
                  Continue with {defaultLabel}
                </Button>
              }
            />
          ) : null}
        </CardContent>
      </Card>
    </OnboardingPanel>
  );
}
