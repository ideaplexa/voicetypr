import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ask } from "@tauri-apps/plugin-dialog";
import { toast } from "sonner";
import { Switch } from "@/components/settings/SettingsSwitch";
import { SettingsPaneRow } from "@/components/settings/settings-ui";
import { useSettings } from "@/contexts/SettingsContext";
import { useEnterprisePolicy } from "@/hooks/useEnterprisePolicy";
import { isCloudEngine } from "@/lib/cloudProviders";
import { machineName } from "@/lib/engine-switch";
import { createLogger } from "@/lib/logger";
import { getModelDisplayName } from "@/lib/model-display";
import { isLocalModel, type AppSettings, type ModelInfo } from "@/types";

const log = createLogger("local-only");

/** The downloaded model to use instead of a cloud or remote source. */
async function downloadedLocalModel(settings: AppSettings): Promise<ModelInfo | undefined> {
  const { models } = await invoke<{ models: ModelInfo[] }>("get_model_status");
  const speaks = (model: ModelInfo) =>
    !model.supported_languages || model.supported_languages.includes(settings.speech_language);
  return models
    .filter((model) => isLocalModel(model) && model.downloaded && !model.requires_setup)
    .sort(
      (a, b) =>
        Number(b.name === settings.current_model) - Number(a.name === settings.current_model) ||
        Number(speaks(b)) - Number(speaks(a)) ||
        (b.accuracy_score ?? 0) - (a.accuracy_score ?? 0),
    )[0];
}

export function LocalOnlyCard() {
  const { settings, updateSettings } = useSettings();
  const { policy, refresh } = useEnterprisePolicy();
  const [pending, setPending] = useState(false);
  const enforced = policy.local_only_enforced;
  const machine = machineName();

  async function turnOn(current: AppSettings) {
    const remote = await invoke<string | null>("get_active_remote_server");
    if (!remote && !isCloudEngine(current.current_model_engine ?? "whisper")) {
      await updateSettings({ local_only_mode: true });
      return;
    }
    const local = await downloadedLocalModel(current);
    const source = remote ? "another computer" : "a cloud service";
    const confirmed = await ask(
      local
        ? `You're transcribing with ${source}. Voicetypr will switch to ${getModelDisplayName(local.name, { [local.name]: local })} on this ${machine}.`
        : `You're transcribing with ${source}, and there's no speech model on this ${machine} yet. Download one in Transcription before you dictate.`,
      { title: "Turn on Local-only?", kind: "warning" },
    );
    if (!confirmed) return;
    await updateSettings({
      local_only_mode: true,
      ...(local ? { current_model: local.name, current_model_engine: local.engine } : {}),
    });
    if (remote) await invoke("set_active_remote_server", { serverId: null });
    if (!local) toast.info("Download a speech model in Transcription to keep dictating.");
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
          checked={enforced || settings?.local_only_mode === true}
          disabled={enforced || pending || !settings}
          onCheckedChange={(checked) => void toggle(checked)}
        />
      }
    />
  );
}
