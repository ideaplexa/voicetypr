import { Button } from "@/components/settings/SettingsButton";
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldGroup,
  FieldTitle,
} from "@/components/ui/field";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Spinner } from "@/components/ui/spinner";
import { Switch } from "@/components/settings/SettingsSwitch";
import { createLogger } from "@/lib/logger";
import { updateService } from "@/services/updateService";
import type { UpdateChannel } from "@/types";
import { isStoreDistribution, type DistributionInfo } from "@/types/distribution";
import { invoke } from "@tauri-apps/api/core";
import { RefreshCw, Rocket } from "lucide-react";
import { getVersion } from "@tauri-apps/api/app";
import { blockedNotice, useEnterprisePolicy } from "@/hooks/useEnterprisePolicy";
import { useUpdateStatus } from "@/hooks/useUpdateStatus";
import { useEffect, useState } from "react";
import { toast } from "sonner";
import { SettingsPaneRow } from "@/components/settings/settings-ui";

import { isMacOS } from "@/lib/platform";

const log = createLogger("settings");
const AUTOSTART_LABEL = isMacOS ? "Open at login" : "Start with Windows";

interface AppBehaviorCardProps {
  rows?: "startup" | "updates";
  pane?: boolean;
  updateChannel: string | null | undefined;
  checkUpdatesAutomatically: boolean | null | undefined;
  onUpdateChannelChange: (channel: UpdateChannel) => Promise<void>;
  onCheckUpdatesAutomaticallyChange: (checked: boolean) => void;
  onLaunchAtStartupResolved: (enabled: boolean) => Promise<void> | void;
}
function minutesAgo(then: number): string {
  const minutes = Math.floor((Date.now() - then) / 60_000);
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes} min ago`;
  return `${Math.floor(minutes / 60)} h ago`;
}

function updateStatusLine(update: ReturnType<typeof useUpdateStatus>): string {
  if (update.install === "restart_pending") return `Update ${update.restartVersion ?? ""} installed. Restart to finish.`.replace("  ", " ");
  if (update.checking) return "Checking…";
  if (update.install === "installing") return "Installing the update…";
  if (update.available) return `Update ${update.available.version} is ready to install.`;
  if (update.result === "error") return "Couldn't check. Try again.";
  if (update.result === "current" && update.lastChecked)
    return `Up to date · checked ${minutesAgo(update.lastChecked)}`;
  return "Your installed version";
}

export function AppBehaviorCard({
  pane = false,
  rows,
  updateChannel,
  checkUpdatesAutomatically,
  onUpdateChannelChange,
  onCheckUpdatesAutomaticallyChange,
  onLaunchAtStartupResolved,
}: AppBehaviorCardProps) {
  const showStartup = rows !== "updates";
  const showUpdates = rows !== "startup";
  const [autostartEnabled, setAutostartEnabled] = useState(false);
  const [autostartLoading, setAutostartLoading] = useState(false);
  const [isCheckingUpdate, setIsCheckingUpdate] = useState(false);
  const [updateDistribution, setUpdateDistribution] = useState<
    "loading" | "direct" | "store" | "error"
  >("loading");
  const [isChangingUpdateChannel, setIsChangingUpdateChannel] = useState(false);
  const [version, setVersion] = useState("—");
  const update = useUpdateStatus();
  const { policy } = useEnterprisePolicy();
  const updatesBlocked = policy.disable_auto_update || policy.local_only;

  useEffect(() => {
    if (!showUpdates) return;
    void getVersion()
      .then(setVersion)
      .catch(() => setVersion("—"));
  }, [showUpdates]);

  useEffect(() => {
    if (!showStartup) return;
    const checkAutostart = async () => {
      try {
        const enabled = await invoke<boolean>("get_autostart_status");
        setAutostartEnabled(enabled);
      } catch (error) {
        log.error("Failed to check autostart status:", error);
      }
    };

    void checkAutostart();
  }, [showStartup]);

  useEffect(() => {
    if (!showUpdates) return;
    invoke<DistributionInfo>("get_distribution_info")
      .then((info) => setUpdateDistribution(isStoreDistribution(info) ? "store" : "direct"))
      .catch((error) => {
        log.error("Failed to check update distribution:", error);
        setUpdateDistribution("error");
      });
  }, [showUpdates]);

  const handleAutostartToggle = async (checked: boolean) => {
    const previous = autostartEnabled;
    const failed = () => toast.error(`Couldn't turn ${checked ? "on" : "off"} "${AUTOSTART_LABEL}". Try again.`);
    setAutostartLoading(true);
    setAutostartEnabled(checked);
    let actualState = previous;
    try {
      actualState = await invoke<boolean>("set_autostart", {
        enabled: checked,
      });
      if (actualState !== checked) failed();
      await onLaunchAtStartupResolved(actualState);
    } catch (error) {
      log.error("Failed to toggle autostart:", error);
      failed();
    } finally {
      // Whatever went wrong, the switch ends on what the system has.
      setAutostartEnabled(actualState);
      setAutostartLoading(false);
    }
  };

  const handleCheckUpdate = async () => {
    setIsCheckingUpdate(true);
    try {
      await updateService.checkForUpdatesManually();
    } finally {
      setIsCheckingUpdate(false);
    }
  };

  const handleUpdateChannelChange = async (value: string) => {
    if (value !== "stable" && value !== "beta") {
      toast.error("Invalid update channel");
      return;
    }

    setIsChangingUpdateChannel(true);
    try {
      const channel: UpdateChannel = value;
      await onUpdateChannelChange(channel);
      // The offer found under the old channel no longer applies.
      updateService.notifyChannelChanged(channel);
      toast.success(channel === "beta" ? "Beta updates enabled" : "Stable updates enabled", {
        description:
          channel === "beta"
            ? `${updatesBlocked ? "" : "Checking for the latest beta. "}Beta builds may be less stable.`
            : "Future checks use stable releases. Switching does not downgrade an installed beta.",
      });
      if (!updatesBlocked) await handleCheckUpdate();
    } catch (error) {
      log.error("Failed to change update channel:", error);
      toast.error("Failed to change update channel");
    } finally {
      setIsChangingUpdateChannel(false);
    }
  };

  if (pane)
    return (
      <>
        {showStartup && (
          <SettingsPaneRow
            className="min-h-[66px]"
            title={AUTOSTART_LABEL}
            description={`Start Voicetypr quietly in the ${isMacOS ? "menu bar" : "system tray"}.`}
            control={
              <Switch
                id="autostart"
                aria-label={AUTOSTART_LABEL}
                checked={autostartEnabled}
                onCheckedChange={handleAutostartToggle}
                disabled={autostartLoading}
              />
            }
          />
        )}
        {showUpdates &&
          (updateDistribution === "store" ? (
            <SettingsPaneRow
              className="min-h-[66px]"
              title="Updates"
              description="Updates are managed by Microsoft Store."
            />
          ) : updateDistribution === "direct" ? (
            <>
              <SettingsPaneRow
                className="min-h-[66px]"
                title={`Voicetypr ${version}`}
                description={updateStatusLine(update)}
                control={
                  update.install === "restart_pending" ? (
                    <Button type="button" size="sm" onClick={() => void update.restartNow()}>
                      Restart
                    </Button>
                  ) : update.available ? (
                    <Button
                      type="button"
                      size="sm"
                      onClick={() => void update.promptInstall()}
                      disabled={updatesBlocked || update.install !== "idle"}
                    >
                      {update.install === "idle" ? "Install" : "Installing…"}
                    </Button>
                  ) : (
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={() => void handleCheckUpdate()}
                      disabled={updatesBlocked || update.checking || isCheckingUpdate || update.install !== "idle"}
                    >
                      Check now
                    </Button>
                  )
                }
              />
              <SettingsPaneRow
                className="min-h-[66px]"
                title="Check for updates automatically"
                description={updatesBlocked ? blockedNotice(policy) : "Look once a day and tell you when one is ready."}
                control={
                  <Switch
                    id="check-updates-automatically"
                    aria-label="Check for updates automatically"
                    checked={!updatesBlocked && (checkUpdatesAutomatically ?? true)}
                    onCheckedChange={onCheckUpdatesAutomaticallyChange}
                    disabled={updatesBlocked}
                  />
                }
              />
              <SettingsPaneRow
                className="min-h-[66px]"
                title="Update channel"
                description="Beta gets features first. You can switch back any time."
                control={
                  <Select
                    items={[
                      { value: "stable", label: "Stable" },
                      { value: "beta", label: "Beta" },
                    ]}
                    value={updateChannel ?? "stable"}
                    onValueChange={(value) =>
                      value != null && void handleUpdateChannelChange(value)
                    }
                    disabled={isChangingUpdateChannel || isCheckingUpdate || update.install !== "idle"}
                  >
                    <SelectTrigger className="w-[110px]" aria-label="Update channel">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="stable">Stable</SelectItem>
                      <SelectItem value="beta">Beta</SelectItem>
                    </SelectContent>
                  </Select>
                }
              />
            </>
          ) : (
            <SettingsPaneRow
              className="min-h-[66px]"
              title="Updates"
              description={
                updateDistribution === "loading"
                  ? "Checking update options…"
                  : "Update options unavailable."
              }
            />
          ))}
      </>
    );

  return (
    <div className="rounded-2xl border border-border bg-card p-4">
      <div className="mb-4 flex items-center gap-2">
        <div className="rounded-md bg-sage-bg p-1.5">
          <Rocket className="h-4 w-4 text-sage" />
        </div>
        <div>
          <h3 className="font-medium">App behavior</h3>
          <p className="text-xs text-muted-foreground">Startup and update defaults</p>
        </div>
      </div>
      <FieldGroup className="gap-4">
        <Field orientation="responsive" className="items-center gap-4">
          <FieldContent>
            <FieldTitle>Launch at Startup</FieldTitle>
            <FieldDescription>Start Voicetypr automatically after login.</FieldDescription>
          </FieldContent>
          <div className="flex items-center justify-end gap-2">
            {autostartLoading && <Spinner className="h-4 w-4 text-muted-foreground" />}
            <Switch
              id="autostart"
              checked={autostartEnabled}
              onCheckedChange={handleAutostartToggle}
              disabled={autostartLoading}
            />
          </div>
        </Field>

        {updateDistribution === "store" ? (
          <Field>
            <FieldContent>
              <FieldTitle>Updates managed by Microsoft Store</FieldTitle>
              <FieldDescription>
                Update channels and installation are controlled by Microsoft Store.
              </FieldDescription>
            </FieldContent>
          </Field>
        ) : updateDistribution === "direct" ? (
          <>
            <Field orientation="responsive" className="items-center gap-4">
              <FieldContent>
                <FieldTitle>Update channel</FieldTitle>
                <FieldDescription>
                  Beta gets early builds for testing. Switching to Stable changes future checks and
                  does not downgrade an installed beta.
                </FieldDescription>
              </FieldContent>
              <Select
                items={[
                  { value: "stable", label: "Stable" },
                  { value: "beta", label: "Beta" },
                ]}
                value={updateChannel ?? "stable"}
                onValueChange={(value) => value != null && void handleUpdateChannelChange(value)}
                disabled={isChangingUpdateChannel || isCheckingUpdate || update.install !== "idle"}
              >
                <SelectTrigger className="w-full md:w-[190px]" aria-label="Update channel">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="stable">Stable</SelectItem>
                  <SelectItem value="beta">Beta</SelectItem>
                </SelectContent>
              </Select>
            </Field>

            <Field orientation="responsive" className="items-center gap-4">
              <FieldContent>
                <FieldTitle>Check for updates automatically</FieldTitle>
                <FieldDescription>
                  {updatesBlocked
                    ? blockedNotice(policy)
                    : "Check the selected channel daily and ask before downloading or installing anything."}
                </FieldDescription>
              </FieldContent>
              <div className="flex flex-col items-end gap-2">
                <Switch
                  id="check-updates-automatically"
                  checked={!updatesBlocked && (checkUpdatesAutomatically ?? true)}
                  onCheckedChange={onCheckUpdatesAutomaticallyChange}
                  disabled={updatesBlocked}
                />
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={handleCheckUpdate}
                  disabled={updatesBlocked || isCheckingUpdate}
                >
                  <RefreshCw className={`h-3.5 w-3.5 ${isCheckingUpdate ? "animate-spin" : ""}`} />
                  {isCheckingUpdate ? "Checking" : "Check updates"}
                </Button>
              </div>
            </Field>
          </>
        ) : (
          <Field>
            <FieldContent>
              <FieldTitle>
                {updateDistribution === "loading"
                  ? "Loading update options"
                  : "Update options unavailable"}
              </FieldTitle>
              <FieldDescription>
                {updateDistribution === "loading"
                  ? "Checking how this installation receives updates."
                  : "Could not verify this installation type. Restart Voicetypr to try again."}
              </FieldDescription>
            </FieldContent>
          </Field>
        )}
      </FieldGroup>
    </div>
  );
}
