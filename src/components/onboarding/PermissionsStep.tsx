import { GetHelpButton } from "@/components/onboarding/GetHelp";
import { MicrophoneCheck } from "@/components/onboarding/MicrophoneCheck";
import type { PermissionState } from "@/components/onboarding/onboardingTypes";
import type { MicrophoneTestStatus } from "@/components/onboarding/useMicrophoneTest";
import { PrimaryButton, SecondaryButton, Tag } from "@/components/onboarding/Frame";
import { isMacOS } from "@/lib/platform";
import { Accessibility, Mic, type LucideIcon } from "lucide-react";
import type { ReactNode } from "react";

type Kind = "microphone" | "accessibility";

function Row({ icon: Icon, title, action, children }: { icon: LucideIcon; title: string; action: ReactNode; children: ReactNode }) {
  return (
    <div className="flex items-center gap-4 px-5 py-2.5">
      <span className="flex size-[42px] shrink-0 items-center justify-center rounded-[11px] bg-sage-bg text-sage">
        <Icon aria-hidden="true" className="size-5" />
      </span>
      <div className="flex min-w-0 flex-1 flex-col items-start gap-1">
        <h3 className="text-[16.5px] leading-[1.2] font-semibold text-foreground">{title}</h3>
        {children}
      </div>
      {action}
    </div>
  );
}

/** Step 2 on macOS: microphone and Accessibility together, with the live check inline. */
export function PermissionsStep({
  permissions,
  isRequestingPermission,
  onRequest,
  onMicrophoneStatus,
}: {
  permissions: { microphone: PermissionState; accessibility: PermissionState };
  isRequestingPermission: string | null;
  onRequest: (type: Kind) => void | Promise<void>;
  onMicrophoneStatus?: (status: MicrophoneTestStatus) => void;
}) {
  const micOff = permissions.microphone.status === "denied" || permissions.microphone.status === "restricted";
  const action = (type: Kind) => {
    const status = permissions[type].status;
    if (status === "granted") return <Tag>Allowed</Tag>;
    // Accessibility is the screen's main action until granted: pasting depends on it.
    const ActionButton = type === "accessibility" ? PrimaryButton : SecondaryButton;
    return (
      <ActionButton
        disabled={status === "checking" || isRequestingPermission === type}
        onClick={() => void onRequest(type)}
      >
        {status === "checking" ? "Checking…"
          : status !== "not_determined" ? "Open System Settings"
          : type === "microphone" ? "Allow microphone"
          : "Enable Accessibility"}
      </ActionButton>
    );
  };
  return (
    <div className="flex flex-col self-stretch overflow-hidden rounded-[14px] border border-border bg-card shadow-[0_8px_24px_rgba(24,24,26,0.04)]">
      <div className="border-b border-border">
        <Row icon={Mic} title="Microphone" action={action("microphone")}>
          <p aria-live="polite" className={micOff ? "text-[14.5px] text-foreground" : "text-[14.5px] text-muted-foreground"}>
            {micOff
              ? `The microphone is off for Voicetypr. Switch it on in ${isMacOS ? "System Settings" : "Settings"}.`
              : "So Voicetypr can hear you."}
          </p>
          {micOff ? <GetHelpButton problem="microphone-permission" /> : null}
        </Row>
        {permissions.microphone.status === "granted" ? (
          <div className="px-5 pb-3">
            <MicrophoneCheck embedded prompt="Can Voicetypr hear you?" onStatusChange={onMicrophoneStatus} onOpenSettings={() => void onRequest("microphone")} />
          </div>
        ) : null}
      </div>
      <Row icon={Accessibility} title="Accessibility" action={action("accessibility")}>
        <p className="text-[14.5px] text-muted-foreground">Lets your shortcut work in any app and pastes your text.</p>
      </Row>
    </div>
  );
}
