import { Segmented } from "@/components/settings/settings-ui";
import { Switch } from "@/components/settings/SettingsSwitch";
import { Spinner } from "@/components/ui/spinner";
import { useSettings } from "@/contexts/SettingsContext";
import { createLogger } from "@/lib/logger";
import type { SpeechModelEngine } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useId, useState, type ReactNode } from "react";
import { toast } from "sonner";
import { supportsFillerRemoval, supportsParagraphs } from "./modelOptionRules";
import { useProviderCapability } from "./useProviderCapability";
import { useRealtimeWords } from "./useRealtimeWords";

const log = createLogger("models");

function OptionRow({
  title,
  description,
  control,
}: {
  title: string;
  description: string;
  control: ReactNode;
}) {
  return (
    <div className="flex items-center justify-between gap-4 py-2.5">
      <div className="min-w-0">
        <p className="text-[13px] font-medium leading-[normal] text-foreground">{title}</p>
        <p className="mt-0.5 text-xs leading-[normal] text-muted-foreground">{description}</p>
      </div>
      <div className="shrink-0">{control}</div>
    </div>
  );
}

type Cleanup = "off" | "voicetypr" | "gemini";

/**
 * "Gemini cleanup" leaves `transcript_remove_fillers` as saved: it is shared by
 * every model, so choosing Gemini here must not change it for the others.
 */
const CLEANUP_PATCHES = {
  off: { transcript_remove_fillers: false, gemini_native_cleanup: false },
  voicetypr: { transcript_remove_fillers: true, gemini_native_cleanup: false },
  gemini: { gemini_native_cleanup: true },
} as const;

function isCleanup(value: string): value is Cleanup {
  return value === "off" || value === "voicetypr" || value === "gemini";
}

function usePolishOn(): boolean {
  const [on, setOn] = useState(false);
  useEffect(() => {
    let active = true;
    void invoke<{ enabled?: boolean } | null>("get_ai_settings")
      .then((value) => {
        if (active) setOn(value?.enabled === true);
      })
      .catch(() => {
        if (active) setOn(false);
      });
    return () => {
      active = false;
    };
  }, []);
  return on;
}

interface ModelOptionsProps {
  engine: SpeechModelEngine;
  modelName: string;
  activeLanguage: string;
  isEnglishOnlyModel: boolean;
}

/** Options for the selected model, shown only where the model supports them. */
export function ModelOptions({
  engine,
  modelName,
  activeLanguage,
  isEnglishOnlyModel,
}: ModelOptionsProps) {
  const { settings, updateSettings } = useSettings();
  const realtime = useRealtimeWords(engine, modelName);
  const polishOn = usePolishOn();
  const baseId = useId();
  const showParagraphs = supportsParagraphs(engine, modelName);
  // Deepgram's WebSocket API has no paragraphs parameter/paragraph transcript.
  // Keep the saved batch preference, but don't offer an ineffective stream switch.
  const paragraphsUnavailable = engine === "deepgram" && settings?.transcription_mode === "live_preview";
  const showFillers = supportsFillerRemoval(activeLanguage, isEnglishOnlyModel);
  const capability = useProviderCapability(engine === "gemini" ? engine : null, modelName);
  // Every catalog Gemini model has native cleanup, so assume it until told otherwise.
  const geminiCleanup = engine === "gemini" && (capability?.native_cleanup ?? true);
  // English Gemini has two cleaners for the same fillers: offer them as one choice.
  const geminiLive =
    engine === "gemini" &&
    settings?.gemini_live_streaming === true &&
    settings.transcription_mode === "live_preview";
  const oneCleanupChoice = geminiCleanup && showFillers && !geminiLive;
  const geminiCleanupLabel = geminiLive ? "Gemini cleanup for uploads" : "Gemini cleanup";
  const cleanup: Cleanup = settings?.gemini_native_cleanup
    ? "gemini"
    : (settings?.transcript_remove_fillers ?? true)
      ? "voicetypr"
      : "off";
  const cleanedTwice = polishOn && settings?.gemini_native_cleanup === true;

  const save = (patch: {
    transcript_paragraphs?: boolean;
    transcript_remove_fillers?: boolean;
    gemini_native_cleanup?: boolean;
    openai_realtime_streaming?: boolean;
    gemini_live_streaming?: boolean;
  }) =>
    updateSettings(patch).catch((error) => {
      log.error("Failed to update transcript option:", error);
      toast.error("Failed to update setting");
    });

  return (
    <div data-testid="model-options">
      <div className="relative divide-y divide-border">
      {engine === "openai" ? (
        <OptionRow
          title="Live streaming (gpt-live-transcribe)"
          description="Words appear while you speak when Real-time words is on. Uses OpenAI's Realtime API at $0.017/min instead of $0.0045/min, and uploads as usual if disconnected."
          control={
            <Switch
              id={`${baseId}-openai-live`}
              aria-label="Live streaming (gpt-live-transcribe)"
              checked={settings?.openai_realtime_streaming ?? false}
              onCheckedChange={(checked) =>
                // Real-time words is offered only once the opt-in is saved.
                void save({ openai_realtime_streaming: checked }).then(realtime.refresh)
              }
            />
          }
        />
      ) : null}
      {engine === "gemini" ? (
        <OptionRow
          title="Live streaming (gemini-transcribe-live-1)"
          description="With Real-time words on, Gemini Live transcribes verbatim and may cost more. If streaming fails, VoiceTypr uploads the recording as usual. Gemini cleanup applies only to uploads."
          control={
            <Switch
              id={`${baseId}-gemini-live`}
              aria-label="Live streaming (gemini-transcribe-live-1)"
              checked={settings?.gemini_live_streaming ?? false}
              onCheckedChange={(checked) =>
                void save({ gemini_live_streaming: checked }).then(realtime.refresh)
              }
            />
          }
        />
      ) : null}
      {realtime.streams ? (
        <OptionRow
          title="Real-time words"
          description="Transcribe while you talk — final text arrives faster"
          control={
            <span className="flex items-center gap-2">
              {realtime.isActivating ? <Spinner className="size-3" /> : null}
              <Switch
                id={`${baseId}-realtime`}
                aria-label="Real-time words"
                checked={realtime.realtimeOn}
                disabled={realtime.isActivating}
                onCheckedChange={(checked) => void realtime.setRealtime(checked)}
              />
            </span>
          }
        />
      ) : null}
      {showParagraphs ? (
        <OptionRow
          title="Paragraphs at long pauses"
          description={
            paragraphsUnavailable
              ? "Deepgram paragraphs need Real-time words off."
              : engine === "deepgram"
                ? "New paragraph at long pauses. Turn off to get Deepgram text sooner."
                : polishOn
                  ? "Starts a new paragraph at long pauses. Polish already handles paragraphs."
                  : "Starts a new paragraph when you pause on long dictations"
          }
          control={
            <Switch
              id={`${baseId}-paragraphs`}
              aria-label="Paragraphs at long pauses"
              checked={settings?.transcript_paragraphs ?? true}
              disabled={paragraphsUnavailable}
              onCheckedChange={(checked) => void save({ transcript_paragraphs: checked })}
            />
          }
        />
      ) : null}
      {oneCleanupChoice ? (
        <div className="py-2.5">
          <p className="text-[13px] font-medium leading-[normal] text-foreground">Cleanup</p>
          <p className="mt-0.5 mb-2 text-xs leading-[normal] text-muted-foreground">
            Gemini cleanup handles fillers and pauses directly on Google's side.
            {cleanedTwice ? " Polish is also on, so text is cleaned twice; one is enough." : ""}
          </p>
          <Segmented
            label="Cleanup"
            value={cleanup}
            onValueChange={(value) => {
              if (isCleanup(value)) void save(CLEANUP_PATCHES[value]);
            }}
            options={[
              { value: "off", label: "Off" },
              { value: "voicetypr", label: "Voicetypr cleanup" },
              { value: "gemini", label: "Gemini cleanup" },
            ]}
          />
        </div>
      ) : null}
      {!oneCleanupChoice &&
      (showFillers || (polishOn && (engine === "parakeet" || engine === "whisper"))) ? (
        <OptionRow
          title="Remove filler words"
          description={
            geminiLive
              ? "VoiceTypr removes fillers locally from live English dictation. This also applies to uploads when Gemini cleanup is off."
              : "Hesitations like um, uh, and accidental repeats — keeps reactions"
          }
          control={
            <Switch
              id={`${baseId}-fillers`}
              aria-label="Remove filler words"
              checked={showFillers && (settings?.transcript_remove_fillers ?? true)}
              disabled={!showFillers}
              onCheckedChange={(checked) => void save({ transcript_remove_fillers: checked })}
            />
          }
        />
      ) : null}
      {geminiCleanup && !oneCleanupChoice ? (
        <OptionRow
          title={geminiCleanupLabel}
          description={
            geminiLive
              ? "Gemini cleans up uploaded recordings, including when live streaming fails. Live transcripts stay verbatim until local processing."
              : polishOn && settings?.gemini_native_cleanup === true
              ? "Gemini cleans up fillers and punctuation directly (overrides Remove filler words). Polish is also on, so text is cleaned twice; one is enough."
              : "Let Gemini clean up filler words and punctuation directly (overrides Remove filler words when on)."
          }
          control={
            <Switch
              id={`${baseId}-gemini-cleanup`}
              aria-label={geminiCleanupLabel}
              checked={settings?.gemini_native_cleanup ?? false}
              onCheckedChange={(checked) => void save({ gemini_native_cleanup: checked })}
            />
          }
        />
      ) : null}
      </div>
    </div>
  );
}
