import { GetHelpButton } from "@/components/onboarding/GetHelp";
import { recordEvent } from "@/lib/observability";
import { MicrophoneSelection } from "@/components/MicrophoneSelection";
import { QuietButton } from "@/components/onboarding/Frame";
import { LevelBars } from "@/components/onboarding/LevelBars";
import { useSettings } from "@/contexts/SettingsContext";
import { useTauriEvent } from "@/hooks/useTauriEvent";
import { isWindows } from "@/lib/platform";
import type { QuickOptions } from "@/pill/quick-settings";
import type { AppSettings } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { CircleCheck } from "lucide-react";
import { useEffect, useState } from "react";
import { useMicrophoneTest, type MicrophoneTestStatus } from "@/components/onboarding/useMicrophoneTest";

async function readInputs() {
  const { mic } = await invoke<QuickOptions>("island_quick_options");
  const prefix = "microphone_";
  const named = mic.options.flatMap(({ id, disabled }) => {
    if (disabled || id === "microphone_default") return [];
    if (id === "microphone:default") return ["default"];
    return id.startsWith(prefix) && id.length > prefix.length ? [id.slice(prefix.length)] : [];
  });
  return {
    devices: [...new Set(named)],
    defaultLabel: mic.options.find(({ id }) => id === "microphone_default")?.label.replace(/^System default/i, "Default"),
  };
}

type SaveState = { status: "saving" } | { status: "failed"; deviceName?: string } | null;

/** The live level, whether we hear you, and the microphone to use. */
export function MicrophoneCheck({ allowed = true, embedded = false, onOpenSettings, onStatusChange, prompt }: { prompt?: string; allowed?: boolean; embedded?: boolean; onOpenSettings?: () => void; onStatusChange?: (status: MicrophoneTestStatus) => void }) {
  const { settings, error, refreshSettings } = useSettings();
  const [retrying, setRetrying] = useState(false);
  const [saveState, setSaveState] = useState<SaveState>(null);
  if (!allowed) return null;
  if (!settings) {
    if (!error || retrying) return <p role="status">Loading microphone settings…</p>;
    return (
      <div role="alert" className="flex items-center gap-2 text-sm">
        Couldn’t load microphone settings.
        <QuietButton onClick={() => {
          setRetrying(true);
          void refreshSettings().finally(() => setRetrying(false));
        }}>Retry</QuietButton>
        <GetHelpButton problem="microphone" />
      </div>
    );
  }
  return <LiveCheck selected={settings.selected_microphone || undefined} onOpenSettings={onOpenSettings} embedded={embedded}
    saveState={saveState} setSaveState={setSaveState} onStatusChange={onStatusChange} prompt={prompt} />;
}

function LiveCheck({ selected, onOpenSettings, embedded, saveState, setSaveState, onStatusChange, prompt = "Say something, for example “hello”" }: {
  prompt?: string;
  selected?: string;
  onOpenSettings?: () => void;
  embedded: boolean;
  saveState: SaveState;
  setSaveState: (state: SaveState) => void;
  onStatusChange?: (status: MicrophoneTestStatus) => void;
}) {
  const { refreshSettings, inSaveQueue, adoptSaved } = useSettings();
  const [inputs, setInputs] = useState<{ attempt: number; selected?: string; choices: Awaited<ReturnType<typeof readInputs>> | null }>();
  const choicesFor = (attempt: number) => inputs && inputs.attempt === attempt && inputs.selected === selected ? inputs.choices : undefined;
  const { levels, status, visible, enabled, attempt, retry } = useMicrophoneTest(selected,
    (run) => !isWindows || !selected || choicesFor(run)?.devices.includes(selected) === true,
  );
  const saving = saveState?.status === "saving";
  const failed = saveState?.status === "failed" ? saveState : null;
  useTauriEvent("audio-devices-updated", () => {
    if (visible && isWindows) retry();
  });
  useEffect(() => {
    if (!visible || !isWindows) return;
    let cancelled = false;
    void readInputs().catch(() => null).then((choices) => {
      if (!cancelled) setInputs({ attempt, selected, choices });
    });
    return () => { cancelled = true; };
  }, [attempt, visible, selected]);
  const choices = choicesFor(attempt);
  useEffect(() => {
    onStatusChange?.(status);
  }, [onStatusChange, status]);
  const disconnected = choices && !enabled;
  const problem = status === "error" || status === "quiet" || status === "paused";

  const choose = async (deviceName: string | undefined) => {
    if (saving) return;
    if (deviceName === selected) {
      setSaveState(null);
      return retry();
    }
    const save = async () => {
      const name = deviceName ?? null;
      try {
        await invoke("set_audio_device", { deviceName: name });
      } catch (error) {
        const saved = await invoke<AppSettings>("get_settings");
        if ((saved.selected_microphone ?? null) !== name) throw error;
      }
      adoptSaved?.({ selected_microphone: name });
    };
    setSaveState({ status: "saving" });
    try {
      await (inSaveQueue ? inSaveQueue(save) : save());
      if (!adoptSaved) await refreshSettings();
      recordEvent({ name: "quick_setting_changed", properties: { setting: "mic", source: "app" } });
      setSaveState(null);
    } catch {
      setSaveState({ status: "failed", deviceName });
    }
  };

  return (
    <div className={embedded
      ? "flex flex-col items-center gap-2 self-stretch rounded-[12px] bg-secondary px-5 py-2.5"
      : "flex flex-col items-center gap-[22px] self-stretch rounded-2xl border border-border bg-card p-7"}>
      {enabled && <LevelBars source={levels} size="lg" />}
      {enabled ? <p role="status" className="flex items-center gap-2 text-base font-semibold text-foreground">
        {status === "heard" && visible ? <CircleCheck aria-hidden="true" className="size-[18px] text-sage" /> : null}
        {!visible || status === "paused" ? "Microphone test paused." : status === "opening" ? "Opening microphone…"
          : status === "heard" ? "We can hear you"
          : status === "quiet" ? "No sound yet"
          : status === "error" ? "Could not open this microphone"
          : prompt}
      </p> : choices === undefined && visible ? <p role="status">Checking…</p> : null}
      <MicrophoneSelection
        value={selected}
        choices={isWindows ? choices ?? { devices: [] } : undefined}
        disabled={saving || !visible || (isWindows && choices === undefined)}
        className="h-10 w-full rounded-[10px] px-3.5 text-[15px]"
        onValueChange={choose}
      />
      {visible && (isWindows || problem) ? (
        <div className="flex flex-wrap items-center justify-center gap-2 text-sm text-muted-foreground">
          {failed ? <span role="alert">Couldn’t save the microphone.</span>
            : choices === null ? <span role="alert">Couldn’t load microphones.</span>
            : disconnected ? <span>The saved microphone isn’t connected.</span>
            : choices?.devices.length === 0 ? <span>Only the system default is listed.</span> : null}
          <QuietButton disabled={saving} onClick={() => failed ? void choose(failed.deviceName) : retry()}>
            {failed || disconnected || problem || (isWindows && !choices?.devices.length) ? "Retry" : "Refresh microphones"}
          </QuietButton>
          {enabled && problem ? (
            <QuietButton onClick={() => void invoke("open_microphone_settings", { sound: true }).catch(() => undefined)}>Sound settings</QuietButton>
          ) : null}
          {enabled && status === "error" && onOpenSettings ? <QuietButton onClick={onOpenSettings}>Open microphone settings</QuietButton> : null}
          {failed || choices === null || disconnected || (enabled && (status === "error" || status === "quiet")) ? <GetHelpButton problem="microphone" /> : null}
        </div>
      ) : null}
    </div>
  );
}
