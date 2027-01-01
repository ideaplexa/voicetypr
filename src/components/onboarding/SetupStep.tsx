import { GetHelpButton } from "@/components/onboarding/GetHelp";
import { moveWithArrows } from "@/components/onboarding/arrowKeys";
import type { PermissionState } from "@/components/onboarding/onboardingTypes";
import { PermissionsStep } from "@/components/onboarding/PermissionsStep";
import { MicrophoneCheck } from "@/components/onboarding/MicrophoneCheck";
import { FrameHeading, FrameKeys, PrimaryButton, QuietButton, Radio, SecondaryButton, Tag } from "@/components/onboarding/Frame";
import type { MicrophoneTestStatus } from "@/components/onboarding/useMicrophoneTest";
import { useShortcutPress } from "@/components/onboarding/useFirstDictation";
import { isMacOS } from "@/lib/platform";
import { cn } from "@/lib/utils";
import { CircleCheck, Mic, Pencil } from "lucide-react";
import { useState, type ReactNode } from "react";

/** Step 2 (permissions and microphone check) and Step 5 (shortcut). */
export function SetupStep({
  part,
  caps,
  holdToTalk,
  onHoldToTalkChange,
  tapOrHold = null,
  permissions,
  isRequestingPermission,
  onRequest,
  editor,
  notice,
  onChangeShortcut,
  onSkipAccessibility,
  onNext,
  nextDisabled,
  saving,
}: {
  part: "permissions" | "shortcut";
  caps: string[];
  holdToTalk: boolean;
  onHoldToTalkChange: (hold: boolean) => void;
  /** Offered only when Tap or hold is already the saved mode. */
  tapOrHold?: { on: boolean; onSelect: () => void } | null;
  permissions: { microphone: PermissionState; accessibility: PermissionState };
  isRequestingPermission: string | null;
  onRequest: (type: "microphone" | "accessibility") => void | Promise<void>;
  /** The shortcut editor while the user is changing it. */
  editor: ReactNode;
  /** Why saving the shortcut failed and how to go on. */
  notice?: ReactNode;
  onChangeShortcut: () => void;
  onSkipAccessibility: () => void;
  onNext: () => void;
  nextDisabled: boolean;
  saving: boolean;
}) {
  const [microphoneStatus, setMicrophoneStatus] = useState<MicrophoneTestStatus>("opening");
  const micGranted = permissions.microphone.status === "granted";
  const micTrouble = micGranted && (microphoneStatus === "quiet" || microphoneStatus === "error" || microphoneStatus === "paused");
  if (part === "permissions" && !isMacOS) {
    const status = permissions.microphone.status;
    const request = () => void onRequest("microphone");
    return (
      <section className="flex w-[600px] flex-col items-center gap-[30px]">
        <FrameHeading title="Can Voicetypr hear you?" line={status === "granted"
          ? "Watch the bars move. This check saves nothing."
          : "Voicetypr needs microphone access to check the sound level."} />
        <div className="flex flex-col self-stretch overflow-hidden rounded-[14px] border border-border bg-card">
          <div className="flex items-center gap-4 px-5 py-4">
            <span className="flex size-[42px] items-center justify-center rounded-[11px] bg-sage-bg text-sage"><Mic aria-hidden="true" className="size-5" /></span>
            <span className="flex min-w-0 flex-1 flex-col gap-1">
              <span className="text-[16.5px] font-semibold text-foreground">Microphone</span>
              <span className="text-[14.5px] text-muted-foreground">So Voicetypr can hear you.</span>
            </span>
            {status === "granted" ? <Tag>Allowed</Tag> : null}
          </div>
          <div className="px-5 pb-5">
            <MicrophoneCheck allowed={status === "granted"} embedded onOpenSettings={request} onStatusChange={setMicrophoneStatus} />
          </div>
        </div>
        {status !== "granted" && (
          <SecondaryButton disabled={status === "checking" || isRequestingPermission === "microphone"} onClick={request}>
            {status === "checking" ? "Checking…" : status === "not_determined" ? "Allow microphone" : "Open microphone settings"}
          </SecondaryButton>
        )}
        {status === "denied" || status === "restricted" ? <GetHelpButton problem="microphone-permission" /> : null}
        <div className="flex flex-col items-center gap-2.5">
          <PrimaryButton disabled={nextDisabled || saving || (micGranted && micTrouble)} onClick={onNext}>Continue</PrimaryButton>
          {micGranted && micTrouble ? <QuietButton disabled={saving} onClick={onNext}>Continue anyway</QuietButton> : null}
        </div>
      </section>
    );
  }
  if (part === "permissions") {
    return (
      <section className="flex w-[620px] flex-col items-center gap-3.5">
        <FrameHeading
          title={micGranted ? (micTrouble ? "We can't hear this mic" : "Say something") : "Let Voicetypr hear you and type for you"}
          line={micGranted
            ? micTrouble
              ? "It is on, but no sound is coming in. Unmute it or pick another one."
              : "Watch the bars move. This check saves nothing."
            : "The meter only shows sound levels. Nothing is recorded until your first try."}
        />
        <PermissionsStep
          permissions={permissions}
          isRequestingPermission={isRequestingPermission}
          onRequest={onRequest}
          onMicrophoneStatus={setMicrophoneStatus}
        />
        <div className="flex flex-col items-center gap-1.5">
          {permissions.accessibility.status === "granted" ? (
            <>
              <PrimaryButton disabled={nextDisabled || saving || micTrouble} onClick={onNext}>Continue</PrimaryButton>
              {micTrouble ? <QuietButton disabled={saving} onClick={onNext}>Continue anyway</QuietButton> : null}
            </>
          ) : (
            <QuietButton disabled={nextDisabled || saving} onClick={onSkipAccessibility}>Skip Accessibility, I’ll paste myself</QuietButton>
          )}
        </div>
      </section>
    );
  }

  const mode = (on: boolean, title: string, line: string, onSelect: () => void) => (
    <button
      type="button"
      role="radio"
      aria-checked={on}
      tabIndex={on ? 0 : -1}
      disabled={saving}
      onClick={onSelect}
      className={cn(
        "flex min-h-[128px] min-w-0 flex-1 flex-col items-start gap-4 rounded-[14px] px-[18px] py-4 text-left",
        on ? "border-[1.5px] border-sage bg-sage-bg" : "border border-border bg-card hover:bg-accent",
      )}
    >
      <span className="flex w-full items-center justify-between gap-3">
        <span className="text-[15px] leading-[1.2] font-semibold text-foreground">{title}</span>
        <Radio on={on} />
      </span>
      <span aria-hidden="true" className={cn("flex h-9 items-end gap-[3px]", on ? "text-sage" : "text-text-3")}>
        {[5, 13, 8, 18, 11, 22, 9, 15, 6, 17, 10, 20, 8, 13, 5].map((height, index) => (
          <span key={index} className="w-[3px] rounded-full bg-current" style={{ height }} />
        ))}
      </span>
      <span className="text-sm leading-[1.3] text-muted-foreground">{line}</span>
    </button>
  );

  return (
    <section className="flex w-[680px] flex-col items-center gap-[30px]">
      {editor ?? (
        <>
          <ShortcutProof caps={caps} saving={saving} onChangeShortcut={onChangeShortcut} />
          <div role="radiogroup" aria-label="How the shortcut works" onKeyDown={moveWithArrows} className="flex gap-4 self-stretch">
            {mode(!holdToTalk && !tapOrHold?.on, "Press to start and stop", "Best for longer thoughts, hands free.", () => onHoldToTalkChange(false))}
            {mode(holdToTalk, "Hold to talk", "Best for quick replies. Let go and it lands.", () => onHoldToTalkChange(true))}
            {tapOrHold ? mode(tapOrHold.on, "Tap or hold", "Tap for longer thoughts, or hold for a quick reply.", tapOrHold.onSelect) : null}
          </div>
          <div className="flex flex-col items-center gap-3">
            <PrimaryButton disabled={nextDisabled || saving} onClick={onNext}>Continue</PrimaryButton>
            <p className="text-sm text-muted-foreground">Press Esc twice to cancel a recording.</p>
          </div>
        </>
      )}
      {notice}
    </section>
  );
}

function ShortcutProof({ caps, saving, onChangeShortcut }: { caps: string[]; saving: boolean; onChangeShortcut: () => void }) {
  const [pressed, setPressed] = useState(false);
  const listening = useShortcutPress(() => setPressed(true));
  return (
    <>
      <FrameHeading title="Your shortcut" line="It works in every app. Press it now to check." />
      <div className="flex flex-col items-center gap-4">
        <FrameKeys caps={caps} size="xl" />
        <div className="flex items-center gap-4">
          <p role="status" aria-live="polite" className={cn("flex items-center gap-1.5 text-sm font-semibold", pressed ? "text-sage" : "text-muted-foreground")}>
            {pressed ? <CircleCheck aria-hidden="true" className="size-4" /> : null}
            {pressed ? "Got it. Your shortcut works." : listening === "failed" ? "Voicetypr couldn’t listen for the press here. Continue and try it in any app." : "Press it now to check."}
          </p>
          <QuietButton className="rounded-[10px] border border-border bg-card px-3 py-2 text-foreground shadow-sm" disabled={saving} onClick={onChangeShortcut}>
            <Pencil aria-hidden="true" className="size-3.5" />
            Change
          </QuietButton>
          {listening === "failed" && !pressed ? <GetHelpButton problem="shortcut" /> : null}
        </div>
      </div>
    </>
  );
}
