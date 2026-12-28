import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ask } from "@tauri-apps/plugin-dialog";
import { toast } from "sonner";
import { Button } from "@/components/settings/SettingsButton";
import { Switch } from "@/components/settings/SettingsSwitch";
import { SettingsPaneRow } from "@/components/settings/settings-ui";
import { useSettings } from "@/contexts/SettingsContext";
import { useEnterprisePolicy } from "@/hooks/useEnterprisePolicy";
import { isCloudEngine } from "@/lib/cloudProviders";
import { languageName, machineName } from "@/lib/engine-switch";
import type { LanguageStatus } from "@/lib/language-status";
import { createLogger } from "@/lib/logger";
import { getModelDisplayName } from "@/lib/model-display";
import { isLocalModel, type AppSettings, type ModelInfo } from "@/types";

const log = createLogger("local-only");

/** The downloaded model that can transcribe the dictation language, if any. */
async function compatibleLocalModel(settings: AppSettings): Promise<ModelInfo | undefined> {
  const { models } = await invoke<{ models: ModelInfo[] }>("get_model_status");
  // The backend's language table decides what is compatible, and ranks it.
  const { local_compatible = [] } = await invoke<LanguageStatus>("get_language_status");
  const ready = local_compatible.flatMap((name) =>
    models.filter(
      (model) => model.name === name && isLocalModel(model) && model.downloaded && !model.requires_setup,
    ),
  );
  return ready.find((model) => model.name === settings.current_model) ?? ready[0];
}

export function LocalOnlyCard() {
  const { settings, updateSettings, refreshSettings } = useSettings();
  const { policy, refresh } = useEnterprisePolicy();
  const [pending, setPending] = useState(false);
  const enforced = policy.local_only_enforced;
  const machine = machineName();
  const localOnly = enforced || settings?.local_only_mode === true;
  const [remoteSelected, setRemoteSelected] = useState(false);

  // Local-only with another computer still selected needs a way to disconnect it.
  useEffect(() => {
    if (!localOnly || pending) return;
    let active = true;
    void invoke<string | null>("get_active_remote_server")
      .then((remote) => {
        if (active) setRemoteSelected(Boolean(remote));
      })
      .catch(() => log.warn("Failed to read the selected computer"));
    return () => {
      active = false;
    };
  }, [localOnly, pending]);

  async function disconnectRemote() {
    try {
      await invoke("set_active_remote_server", { serverId: null });
      setRemoteSelected(false);
    } catch {
      log.error("Failed to disconnect the other computer");
      setRemoteSelected(true);
      toast.error("Local-only is on, but Voicetypr couldn't disconnect the other computer.");
      await refreshSettings();
    }
  }

  async function retryDisconnect() {
    setPending(true);
    try {
      await disconnectRemote();
    } finally {
      setPending(false);
    }
  }

  async function turnOn(current: AppSettings) {
    const remote = await invoke<string | null>("get_active_remote_server");
    if (!remote && !isCloudEngine(current.current_model_engine ?? "whisper")) {
      await updateSettings({ local_only_mode: true });
      return;
    }
    const local = await compatibleLocalModel(current);
    const source = remote ? "another computer" : "a cloud service";
    const confirmed = await ask(
      local
        ? `You're transcribing with ${source}. Voicetypr will switch to ${getModelDisplayName(local.name, { [local.name]: local })} on this ${machine}.`
        : `You're transcribing with ${source}, and no downloaded model on this ${machine} can transcribe ${languageName(current.speech_language)}. Download one in Transcription before you dictate.`,
      { title: "Turn on Local-only?", kind: "warning" },
    );
    if (!confirmed) return;
    await updateSettings({
      local_only_mode: true,
      ...(local ? { current_model: local.name, current_model_engine: local.engine } : {}),
    });
    if (remote) await disconnectRemote();
    if (!local) toast.info("Download a compatible speech model in Transcription to keep dictating.");
  }

  async function toggle(enabled: boolean) {
    if (!settings) return;
    setPending(true);
    try {
      if (enabled) await turnOn(settings);
      else await updateSettings({ local_only_mode: false });
    } catch {
      log.error("Failed to change Local-only");
      toast.error("Couldn't change Local-only.");
    } finally {
      await refresh();
      setPending(false);
    }
  }

  const title = enforced ? "Local-only · Managed" : "Local-only";
  return (
    <>
    <SettingsPaneRow
      title={title}
      description={
        enforced
          ? "Set by your organization."
          : `Your voice and text stay on this ${machine}. Turns off cloud transcription, cloud Polish, other computers, sync, updates and diagnostic uploads.`
      }
      control={
        <Switch
          aria-label={title}
          checked={localOnly}
          disabled={enforced || pending || !settings}
          onCheckedChange={(checked) => void toggle(checked)}
        />
      }
    />
    {localOnly && remoteSelected && !pending ? (
      <SettingsPaneRow
        title="Another computer is still selected"
        description="Local-only is on, but disconnecting it failed or hasn't happened yet."
        control={
          <Button size="sm" variant="outline" onClick={() => void retryDisconnect()}>
            Retry
          </Button>
        }
      />
    ) : null}
    </>
  );
}
