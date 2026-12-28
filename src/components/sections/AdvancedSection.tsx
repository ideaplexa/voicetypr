import type { ScreenId } from "@/components/navigation";
import { PermissionErrorBoundary } from "@/components/PermissionErrorBoundary";
import { ResetSection } from "@/components/sections/ResetSection";
import {
  SettingsCard,
  SettingsHeader,
  SettingsPaneHeader,
  SettingRow,
} from "@/components/settings/settings-ui";
import { Button } from "@/components/settings/SettingsButton";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/components/ui/tooltip";
import { useReadiness } from "@/contexts/ReadinessContext";
import { isMacOS } from "@/lib/platform";
import {
  CheckCircle,
  Download,
  Keyboard,
  HelpCircle,
  Loader2,
  Mic,
  RefreshCw,
  ShieldCheck,
  Type,
  Wrench,
  type LucideIcon,
} from "lucide-react";
import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";

const ACCESSIBILITY_COPY = "Lets your shortcut work in any app and pastes your text.";

interface QuickFix {
  id: string;
  title: string;
  icon: LucideIcon;
  sentence: string;
  button: string;
  target: "recording" | "transcription" | "accessibility";
}

function quickFixes(): QuickFix[] {
  const accessibility = { button: "Open Accessibility settings", target: "accessibility" } as const;
  const recording = { button: "Open Recording", target: "recording" } as const;
  return [
    {
      id: "recording",
      title: "Recording not working",
      icon: Mic,
      sentence: "Check that the right microphone is selected.",
      ...recording,
    },
    {
      id: "insertion",
      title: "Text not inserting",
      icon: Type,
      sentence: isMacOS
        ? "Click into a text field and check that Accessibility is allowed."
        : "Click into a text field and check that Paste automatically is on.",
      ...(isMacOS ? accessibility : recording),
    },
    {
      id: "hotkey",
      title: "Shortcut not responding",
      icon: Keyboard,
      sentence: isMacOS
        ? "Check that Accessibility is allowed."
        : "Pick a shortcut no other app uses.",
      ...(isMacOS ? accessibility : recording),
    },
    {
      id: "download",
      title: "Model download stuck",
      icon: Download,
      sentence: "Check your internet connection, then cancel the download and start it again.",
      button: "Open Transcription",
      target: "transcription",
    },
  ];
}

export function AdvancedSection({
  embedded = false,
  onNavigate,
}: { embedded?: boolean; onNavigate?: (screen: ScreenId) => void } = {}) {
  const [isRequestingPermission, setIsRequestingPermission] = useState<string | null>(null);
  const showAccessibility = isMacOS;
  const {
    hasAccessibilityPermission,
    hasMicrophonePermission,
    isLoading,
    requestAccessibilityPermission,
    requestMicrophonePermission,
    checkAccessibilityPermission,
    checkMicrophonePermission,
  } = useReadiness();

  const handleRequestPermission = async (type: "microphone" | "accessibility") => {
    setIsRequestingPermission(type);
    try {
      if (type === "microphone") {
        await requestMicrophonePermission();
      } else {
        await requestAccessibilityPermission();
      }
    } finally {
      setIsRequestingPermission(null);
    }
  };

  const refresh = async () => {
    await Promise.all([checkAccessibilityPermission(), checkMicrophonePermission()]);
  };

  const openQuickFix = (target: QuickFix["target"]) => {
    if (target === "accessibility") void invoke("open_accessibility_settings");
    else onNavigate?.(target);
  };

  const permissionData = [
    {
      type: "microphone" as const,
      icon: Mic,
      title: "Microphone",
      description: embedded ? "Needed to hear you." : "To record your voice for transcription",
      status: hasMicrophonePermission ? "granted" : isLoading ? "checking" : "denied",
    },
    ...(showAccessibility
      ? [
          {
            type: "accessibility" as const,
            icon: Keyboard,
            title: "Accessibility",
            description: ACCESSIBILITY_COPY,
            status: hasAccessibilityPermission ? "granted" : isLoading ? "checking" : "denied",
          },
        ]
      : []),
    // Automation permission removed for now
    // Can be re-enabled later if needed:
    // {
    //   type: "automation" as const,
    //   icon: TextCursor,
    //   title: "Automation",
    //   description: "To automatically paste transcribed text at cursor",
    //   status: permissions.automation
    // }
  ];

  return (
    <PermissionErrorBoundary>
      <div className={embedded ? "flex flex-col gap-3" : "h-full min-h-0 overflow-auto"}>
        {embedded ? (
          <SettingsPaneHeader
            title="Troubleshooting"
            description="Permissions, quick fixes and reset. Check here before reporting a problem."
          />
        ) : (
          <SettingsHeader
            title={
              <span className="flex items-center gap-2">
                Troubleshooting
                <Dialog>
                  <DialogTrigger
                    render={
                      <Button
                        type="button"
                        variant="ghost"
                        size="icon-sm"
                        aria-label="Troubleshooting guide"
                        className="size-7 rounded-full text-muted-foreground"
                      />
                    }
                  >
                    <HelpCircle className="h-4 w-4" />
                  </DialogTrigger>
                  <DialogContent className="sm:max-w-lg">
                    <DialogHeader>
                      <DialogTitle>Troubleshooting guide</DialogTitle>
                      <DialogDescription>
                        Troubleshooting covers permissions, troubleshooting, and reset tools.
                      </DialogDescription>
                    </DialogHeader>
                    <div className="space-y-3 text-sm leading-6 text-muted-foreground">
                      <p>
                        <strong className="text-foreground">Permissions</strong> refreshes
                        microphone and accessibility access after macOS changes.
                      </p>
                      <p>
                        <strong className="text-foreground">Reset</strong> lets you repeat
                        onboarding or erase app data.
                      </p>
                    </div>
                  </DialogContent>
                </Dialog>
              </span>
            }
            description="Permissions, troubleshooting, and reset tools."
          />
        )}

        {/* Permissions Section - Only show on macOS */}
        {
          <SettingsCard
            compact={embedded}
            icon={embedded ? undefined : ShieldCheck}
            title="Permissions"
            description={
              embedded ? undefined : "System access Voicetypr needs to record and trigger hotkeys."
            }
            action={
              <TooltipProvider>
                <Tooltip>
                  <TooltipTrigger
                    render={
                      <Button
                        size="sm"
                        variant="ghost"
                        aria-label="Refresh permission status"
                        onClick={() => refresh()}
                        disabled={isLoading}
                        className="h-8 px-2"
                      />
                    }
                  >
                    {isLoading ? (
                      <Loader2 className="h-4 w-4 animate-spin" />
                    ) : (
                      <RefreshCw className="h-4 w-4" />
                    )}
                  </TooltipTrigger>
                  <TooltipContent>
                    <p>Refresh permission status</p>
                  </TooltipContent>
                </Tooltip>
              </TooltipProvider>
            }
          >
            {!isMacOS ? (
              <SettingRow
                title="Microphone privacy"
                description="Windows Settings → Privacy → Microphone must allow desktop apps."
              >
                <Button
                  size="sm"
                  variant="outline"
                  onClick={() => {
                    // The shell/opener scopes only allow http(s)/mailto/tel, so use the
                    // backend command that opens ms-settings:privacy-microphone.
                    void invoke("open_microphone_settings");
                  }}
                >
                  Open Windows Settings
                </Button>
              </SettingRow>
            ) : null}
            {(showAccessibility ? permissionData : []).map((perm) => (
              <SettingRow
                className={
                  embedded ? "min-h-[60px] !mt-0 !border-border !py-3 first:!border-t-0" : undefined
                }
                key={perm.type}
                title={
                  <span className="flex items-center gap-2.5">
                    {!embedded ? <perm.icon className="h-4 w-4 text-muted-foreground" /> : null}
                    {perm.title}
                  </span>
                }
                description={perm.description}
              >
                {perm.status === "checking" ? (
                  <Loader2 className="h-4 w-4 animate-spin text-muted-foreground" />
                ) : perm.status === "granted" ? (
                  <div
                    className={
                      embedded
                        ? "flex items-center gap-1.5 rounded-full bg-sage-bg px-2.5 py-1 text-sage"
                        : "flex items-center gap-1.5 text-sage"
                    }
                  >
                    <CheckCircle className="h-4 w-4" />
                    <span className="text-sm">Granted</span>
                  </div>
                ) : (
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={() => handleRequestPermission(perm.type)}
                    disabled={isRequestingPermission === perm.type}
                  >
                    {isRequestingPermission === perm.type ? (
                      <Loader2 className="h-3 w-3 animate-spin" />
                    ) : (
                      "Grant"
                    )}
                  </Button>
                )}
              </SettingRow>
            ))}

          </SettingsCard>
        }

        <SettingsCard
          compact={embedded}
          icon={embedded ? undefined : Wrench}
          title="Quick fixes"
          description={
            embedded ? undefined : "Common issues you can check yourself before reporting."
          }
        >
          <div className={embedded ? "" : "mt-4"}>
            {quickFixes().map((fix) => {
              const Icon = fix.icon;
              return (
                <SettingRow
                  key={fix.id}
                  title={
                    <span className="flex items-center gap-2.5">
                      {!embedded ? <Icon className="size-4 text-muted-foreground" /> : null}
                      {fix.title}
                    </span>
                  }
                  description={fix.sentence}
                >
                  <Button size="sm" variant="outline" onClick={() => openQuickFix(fix.target)}>
                    {fix.button}
                  </Button>
                </SettingRow>
              );
            })}
          </div>
        </SettingsCard>

        <ResetSection pane={embedded} />
      </div>
    </PermissionErrorBoundary>
  );
}
