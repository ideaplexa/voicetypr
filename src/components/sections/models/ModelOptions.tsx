import { Switch } from "@/components/settings/SettingsSwitch";
import { Spinner } from "@/components/ui/spinner";
import { useSettings } from "@/contexts/SettingsContext";
import { createLogger } from "@/lib/logger";
import type { SpeechModelEngine } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useId, useState, type ReactNode } from "react";
import { toast } from "sonner";
import { supportsFillerRemoval, supportsParagraphs } from "./modelOptionRules";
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

  const save = (patch: {
    transcript_paragraphs?: boolean;
    transcript_remove_fillers?: boolean;
    gemini_native_cleanup?: boolean;
  }) => {
    void updateSettings(patch).catch((error) => {
      log.error("Failed to update transcript option:", error);
      toast.error("Failed to update setting");
    });
  };

  return (
    <div data-testid="model-options">
      <div className="relative divide-y divide-border">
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
              onCheckedChange={(checked) => save({ transcript_paragraphs: checked })}
            />
          }
        />
      ) : null}
      {showFillers || (polishOn && (engine === "parakeet" || engine === "whisper")) ? (
        <OptionRow
          title="Remove filler words"
          description="Hesitations like um, uh, and accidental repeats — keeps reactions"
          control={
            <Switch
              id={`${baseId}-fillers`}
              aria-label="Remove filler words"
              checked={showFillers && (settings?.transcript_remove_fillers ?? true)}
              disabled={!showFillers}
              onCheckedChange={(checked) => save({ transcript_remove_fillers: checked })}
            />
          }
        />
      ) : null}
      {engine === "gemini" ? (
        <OptionRow
          title="Gemini cleanup"
          description={
            polishOn && settings?.gemini_native_cleanup === true
              ? "Gemini cleans up fillers and punctuation directly (overrides Remove filler words). Polish is also on, so text is cleaned twice; one is enough."
              : "Let Gemini clean up filler words and punctuation directly (overrides Remove filler words when on)."
          }
          control={
            <Switch
              id={`${baseId}-gemini-cleanup`}
              aria-label="Gemini cleanup"
              checked={settings?.gemini_native_cleanup ?? false}
              onCheckedChange={(checked) => save({ gemini_native_cleanup: checked })}
            />
          }
        />
      ) : null}
      </div>
    </div>
  );
}
