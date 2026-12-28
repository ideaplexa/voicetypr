import { Switch } from "@/components/settings/SettingsSwitch";
import { AlertTriangle, Network } from "lucide-react";
import { SettingsPaneRow } from "@/components/settings/settings-ui";
import type { HostLicenseRefusal } from "./types";
import { isMacOS } from "@/lib/platform";

const HOST_LICENSE_NOTICE: Record<HostLicenseRefusal, string> = {
  host_license_required:
    "Paused: this computer has no active license or trial, so other computers can't transcribe here.",
  host_license_unverified:
    "Paused: Voicetypr couldn't check this computer's license, so other computers can't transcribe here. Check Settings → License & account.",
};

interface SharingStatusHeaderProps {
  pane?: boolean;
  enabled: boolean;
  loading: boolean;
  hostLicenseRefusal?: HostLicenseRefusal | null;
  activeRemoteServer: string | null;
  hasShareableModel: boolean;
  currentSelectionShareable: boolean;
  modelDisplayName: string | null;
  onToggleSharing: (checked: boolean) => void;
  /** Why sharing is off, when a restriction turns it off. */
  blocked?: string;
}

export function SharingStatusHeader({
  pane = false,
  enabled,
  loading,
  hostLicenseRefusal,
  activeRemoteServer,
  hasShareableModel,
  currentSelectionShareable,
  modelDisplayName,
  onToggleSharing,
  blocked,
}: SharingStatusHeaderProps) {
  const computer = isMacOS ? "Mac" : "PC";
  const shareTitle = `Share this ${computer}`;
  const licenseNotice = hostLicenseRefusal ? HOST_LICENSE_NOTICE[hostLicenseRefusal] : null;
  const cannotStart =
    !!activeRemoteServer || !hasShareableModel || !currentSelectionShareable || !!licenseNotice;
  if (blocked)
    return (
      <SettingsPaneRow
        className={pane ? undefined : "px-4"}
        title={shareTitle}
        description={blocked}
        control={<Switch id="network-sharing" aria-label={shareTitle} checked={false} disabled />}
      />
    );
  if (pane)
    return (
      <>
        <SettingsPaneRow
          title={shareTitle}
          description={
            enabled
              ? `${modelDisplayName ?? "The selected model"} is available on your network.`
              : "Other computers can use this computer to transcribe."
          }
          control={
            <Switch
              id="network-sharing"
              aria-label={shareTitle}
              checked={enabled}
              onCheckedChange={onToggleSharing}
              disabled={loading || (!enabled && cannotStart)}
            />
          }
        />
        {licenseNotice ? (
          <p role="status" className="inline-flex items-center gap-2 pb-3 text-xs text-foreground">
            <span aria-hidden className="size-1.5 shrink-0 rounded-full bg-warn" />
            {licenseNotice}
          </p>
        ) : null}
        {!enabled && !hasShareableModel ? (
          <p className="pb-3 text-xs text-muted-foreground">
            Remote sharing requires a downloaded Whisper or Parakeet model on this device.
          </p>
        ) : null}
        {!enabled && activeRemoteServer ? (
          <p className="pb-3 text-xs text-muted-foreground">
            Stop using the remote Voicetypr before sharing this device.
          </p>
        ) : null}
        {!enabled && !currentSelectionShareable && hasShareableModel && !activeRemoteServer ? (
          <p className="pb-3 text-xs text-muted-foreground">
            Select a local model in Transcription to enable sharing.
          </p>
        ) : null}
      </>
    );
  return (
    <>
      <div className="px-4 py-3 border-b border-border/50">
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-2">
            <div className="p-1.5 rounded-md bg-sage-bg">
              <Network className="h-4 w-4 text-sage" />
            </div>
            <div>
              <h3 className="font-medium">Remote Transcription</h3>
              <p className="text-xs text-muted-foreground">
                Use this device's transcription from another Voicetypr app
              </p>
            </div>
          </div>
          <Switch
            id="network-sharing"
            checked={enabled}
            onCheckedChange={onToggleSharing}
            disabled={loading || (!enabled && cannotStart)}
          />
        </div>
      </div>

      {licenseNotice && (
        <div className="px-4 py-3">
          <div
            role="status"
            className="flex items-start gap-2 p-3 rounded-lg bg-warn-bg border border-warn/25"
          >
            <AlertTriangle className="h-4 w-4 text-warn mt-0.5 flex-shrink-0" />
            <p className="text-xs text-warn">{licenseNotice}</p>
          </div>
        </div>
      )}

      {!hasShareableModel && !enabled && (
        <div className="px-4 py-3">
          <div className="flex items-start gap-2 p-3 rounded-lg bg-warn-bg border border-warn/25">
            <AlertTriangle className="h-4 w-4 text-warn mt-0.5 flex-shrink-0" />
            <div>
              <p className="text-sm font-medium text-warn">
                No shareable local model
              </p>
              <p className="text-xs text-warn">
                Remote sharing requires a downloaded Whisper or Parakeet model on this device.
              </p>
            </div>
          </div>
        </div>
      )}

      {hasShareableModel && !currentSelectionShareable && !enabled && !activeRemoteServer && (
        <div className="px-4 py-3">
          <div className="flex items-start gap-2 p-3 rounded-lg bg-warn-bg border border-warn/25">
            <AlertTriangle className="h-4 w-4 text-warn mt-0.5 flex-shrink-0" />
            <div>
              <p className="text-sm font-medium text-warn">
                Current model cannot be shared
              </p>
              <p className="text-xs text-warn">
                Cloud sources cannot be shared over the network. Select a downloaded Whisper or
                Parakeet model in Transcription to enable sharing.
              </p>
            </div>
          </div>
        </div>
      )}

      {activeRemoteServer && !enabled && (
        <div className="px-4 py-3">
          <div className="flex items-start gap-2 p-3 rounded-lg bg-sage-bg/60 border border-sage/20">
            <Network className="h-4 w-4 text-sage mt-0.5 flex-shrink-0" />
            <div>
              <p className="text-sm font-medium text-foreground">Using remote Voicetypr</p>
              <p className="text-xs text-muted-foreground">
                Remote transcription is unavailable while using another Voicetypr device as your
                model source.
              </p>
            </div>
          </div>
        </div>
      )}

      {hasShareableModel &&
        currentSelectionShareable &&
        !enabled &&
        modelDisplayName &&
        !activeRemoteServer && (
          <div className="px-4 py-3">
            <p className="text-xs text-muted-foreground">
              Off — {modelDisplayName} is only available on this device.
            </p>
          </div>
        )}
    </>
  );
}
