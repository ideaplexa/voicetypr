import { GetHelpButton } from "@/components/onboarding/GetHelp";
import { formatModelSize } from "@/lib/formatModelSize";
import appIcon from "../../../src-tauri/icons/128x128@2x.png";
import { PillPreview } from "@/components/discovery/PillPreview";
import { MicrophoneSelection } from "@/components/MicrophoneSelection";
import { LevelBars } from "@/components/onboarding/LevelBars";
import { languages } from "@/components/languages";
import { FrameHeading, FrameKeys, PrimaryButton, QuietButton, SecondaryButton, Tag } from "@/components/onboarding/Frame";
import { failureReason } from "@/components/onboarding/OfflinePreparationStatus";
import type { PermissionStatus } from "@/components/onboarding/onboardingTypes";
import { useFirstDictation, type FirstDictation, type useTryAllowance } from "@/components/onboarding/useFirstDictation";
import { useSettings } from "@/contexts/SettingsContext";
import { isMacOS } from "@/lib/platform";
import type { AppSettings } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { Check, MicOff, PencilLine, RotateCcw } from "lucide-react";
import { useCallback, useEffect, useState } from "react";

/** A local model still downloading, for the Almost ready state. */
export interface TryDownload {
  model: string;
  progress: number | undefined;
  /** Bytes, when known. */
  size: number | undefined;
  error: string | undefined;
  /** Downloaded and being checked once before it can run. */
  verifying: boolean;
  onRetry: () => void;
}

/** Where a try's words are shown. A picture of a note, not a field: nothing is typed or saved here. */
function PracticeNote({ children, tag }: { children: React.ReactNode; tag?: string }) {
  return (
    <div
      role="group"
      aria-label="Practice note"
      className="flex min-h-[150px] flex-col self-stretch overflow-hidden rounded-[14px] border border-border bg-card"
    >
      <div className="flex h-[34px] shrink-0 items-center gap-2 bg-secondary px-3.5">
        <PencilLine aria-hidden="true" className="size-[13px] text-muted-foreground" />
        <span className="flex-1 text-[13px] font-medium text-muted-foreground">Practice note · your words appear here</span>
        {tag ? <Tag><Check aria-hidden="true" className="size-3" />{tag}</Tag> : null}
      </div>
      <div className="flex flex-1 flex-col items-start gap-1.5 px-[18px] py-4">{children}</div>
    </div>
  );
}

const clock = (seconds: number) => `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;

function useElapsed(active: boolean) {
  const [seconds, setSeconds] = useState(0);
  const [wasActive, setWasActive] = useState(active);
  if (wasActive !== active) {
    setWasActive(active);
    if (!active) setSeconds(0);
  }
  useEffect(() => {
    if (!active) return;
    const started = Date.now();
    const timer = window.setInterval(() => setSeconds(Math.round((Date.now() - started) / 1000)), 1000);
    return () => window.clearInterval(timer);
  }, [active]);
  return clock(seconds);
}

/** What to say: a line to read in English, anything at all in a language Voicetypr has no line for. */
function samplePhrase(language: string) {
  if (language === "en") return "“Let’s meet Friday at three to plan the launch.”";
  const label = languages.find((item) => item.value === language)?.label;
  return label ? `Say anything in ${label}` : "Say anything";
}

/** Step 6: ready, listening, worked, almost-ready and no-sound in one continuous try. */
export function TryStep({
  tries,
  caps,
  holdToTalk,
  engineReady,
  download,
  microphone,
  clickToTalk,
  pasteYourself = false,
  language = "en",
  onAllowMicrophone,
  onResult,
  result = null,
  onTryAgain,
  onContinue,
  onChooseEngine,
  onSkip,
  paused = false,
}: {
  tries?: ReturnType<typeof useTryAllowance>;
  caps: string[];
  holdToTalk: boolean;
  engineReady: boolean;
  /** Set while the on-device model is not ready. */
  download: TryDownload | null;
  microphone: PermissionStatus;
  /** macOS without Accessibility: the shortcut can't reach the app, so the note offers a click. */
  clickToTalk: boolean;
  /** macOS without Accessibility: Voicetypr can't paste into other apps, so it never says it will. */
  pasteYourself?: boolean;
  /** The spoken language, for what to say. */
  language?: string;
  onAllowMicrophone: () => Promise<boolean>;
  onResult: (result: FirstDictation) => void;
  /** The completed try; when set, this same step is the result screen. */
  result?: FirstDictation | null;
  onTryAgain?: () => void;
  onContinue?: () => void;
  /** Back to choosing an engine, when none is connected. */
  onChooseEngine?: () => void;
  /** Moves on without a dictation of their own. */
  onSkip: () => void;
  /** The shortcut is handed back while something covers the step, such as the report dialog. */
  paused?: boolean;
}) {
  const [waited, setWaited] = useState(!engineReady);
  const [readyBefore, setReadyBefore] = useState(engineReady);
  if (readyBefore !== engineReady) {
    setReadyBefore(engineReady);
    setWaited(!engineReady);
  }
  const { listening, working, levels, allowance, problem, dismissProblem, start, stop } =
    useFirstDictation(engineReady && !waited && !paused && !result, holdToTalk, onResult, tries);
  const elapsed = useElapsed(listening || working);
  const micOff = microphone === "denied" || microphone === "restricted";
  const [screenHolding, setScreenHolding] = useState(false);
  const beginScreenHold = () => {
    setScreenHolding(true);
    void start("click");
  };
  const endScreenHold = useCallback(() => {
    if (!screenHolding) return;
    setScreenHolding(false);
    void stop();
  }, [screenHolding, stop]);
  useEffect(() => {
    if (!screenHolding) return;
    const keyUp = (event: KeyboardEvent) => {
      if (event.key === " " || event.key === "Enter") endScreenHold();
    };
    const pointerDone = () => endScreenHold();
    window.addEventListener("keyup", keyUp);
    window.addEventListener("pointerup", pointerDone);
    window.addEventListener("pointercancel", pointerDone);
    return () => {
      window.removeEventListener("keyup", keyUp);
      window.removeEventListener("pointerup", pointerDone);
      window.removeEventListener("pointercancel", pointerDone);
    };
  }, [screenHolding, endScreenHold]);

  if (result) {
    return (
      <section className="flex w-[620px] flex-col items-center gap-[30px]">
        <FrameHeading title="That’s it. You’re dictating." line={pasteYourself
          ? "The words landed in the note. In other apps, press ⌘V to paste."
          : "The words landed in the note. In other apps they land where your cursor is."} />
        <PracticeNote tag={pasteYourself ? "Written" : "Pasted"}>
          <p className="text-[16px] leading-[1.55] whitespace-pre-wrap text-foreground">{result.typed}</p>
        </PracticeNote>
        <PillPreview appIcon={appIcon} wordCount={result.words} state="pasted" scale={1.2} />
        <div className="flex items-center gap-3.5">
          {onTryAgain ? (
            <QuietButton onClick={onTryAgain}>
              <RotateCcw aria-hidden="true" className="size-[15px]" />
              Try again
            </QuietButton>
          ) : null}
          <PrimaryButton onClick={onContinue ?? onSkip}>Continue</PrimaryButton>
        </div>
      </section>
    );
  }

  if (waited) {
    const percent = download?.progress === undefined ? (engineReady || download?.verifying ? 100 : 0) : Math.round(download.progress);
    return (
      <section className="flex w-[560px] flex-col items-center gap-[30px]">
        <FrameHeading
          title="Almost ready"
          line={download?.error
            ? `${download.model} has to finish downloading before you can try it.`
            : download?.verifying
              ? `Checking ${download.model}. This happens once.`
              : download
                ? "You can dictate the moment it is done. This screen moves on by itself."
                : "Your engine isn’t connected yet. Choose one to try it here."}
        />
        {download ? (
          <div className="flex flex-col gap-3 self-stretch rounded-2xl border border-border bg-card p-6">
            <div className="flex items-center">
              <span className="flex-1 text-base font-semibold text-foreground">{download.model}</span>
              {download.error ? null : (
                <span className="text-sm text-muted-foreground tabular-nums">
                  {download.size ? `${formatModelSize((download.size * percent) / 100)} of ${formatModelSize(download.size)} · ${percent}%` : `${percent}%`}
                </span>
              )}
            </div>
            {download.error ? (
              <div role="alert" className="flex items-center gap-3 text-sm text-destructive">
                <p className="flex-1">The download stopped. {failureReason(download.error)}</p>
                <GetHelpButton problem="model-download" />
                <SecondaryButton onClick={download.onRetry}>Retry</SecondaryButton>
              </div>
            ) : (
              <span
                role="progressbar"
                aria-label={`Downloading ${download.model}`}
                aria-valuenow={percent}
                aria-valuemin={0}
                aria-valuemax={100}
                className="relative h-1.5 self-stretch overflow-hidden rounded-[3px] bg-border"
              >
                <span className="absolute inset-y-0 left-0 rounded-[3px] bg-sage" style={{ width: `${percent}%` }} />
              </span>
            )}
          </div>
        ) : null}
        <div className="flex items-center gap-3.5">
          {!download && !engineReady && onChooseEngine ? (
            <PrimaryButton onClick={onChooseEngine}>Choose an engine</PrimaryButton>
          ) : (
            <PrimaryButton disabled={!engineReady} onClick={() => setWaited(false)}>Try it</PrimaryButton>
          )}
          <QuietButton onClick={onSkip}>Skip the practice</QuietButton>
        </div>
      </section>
    );
  }

  if (allowance?.kind === "pending" && !listening) {
    return <FrameHeading title="Say your first words" line={<span role="status">Checking…</span>} />;
  }

  if (allowance?.kind === "usedUp" && !listening && !working) {
    const reason = problem?.replace(/\. [^.]*try again\.$/i, ".");
    return (
      <section className="flex w-[560px] flex-col items-center gap-[30px]">
        <FrameHeading title="Your first tries are used up" line={reason ?? `This ${isMacOS ? "Mac" : "PC"} has had its first tries.`} />
        <PrimaryButton onClick={onSkip}>Continue</PrimaryButton>
        {reason ? <GetHelpButton problem="first-try" /> : null}
      </section>
    );
  }

  const noSound = Boolean(problem?.includes("didn’t hear"));
  if (noSound && !micOff && !listening && !working) {
    return <NoSound onRetry={() => { dismissProblem(); void start("click"); }} />;
  }

  if (listening || working) {
    return (
      <section className="flex w-[560px] flex-col items-center gap-[30px]">
        <FrameHeading title={working ? "Writing it down…" : "Listening"} line={working ? "Almost there." : holdToTalk ? "Let go when you’re done." : "Press it again when you’re done."} />
        <div className="flex flex-col items-center gap-5 rounded-[16px] border border-border bg-card px-10 py-8">
          <LevelBars source={levels} size="lg" />
          <p role="status" className="text-[28px] leading-none font-semibold text-foreground tabular-nums">{elapsed}</p>
          <p className="text-sm text-muted-foreground">{working ? "Transcribing…" : "Listening…"} · Press Esc twice to cancel</p>
        </div>
        {clickToTalk && !working ? (
          holdToTalk ? (
            <QuietButton
              onPointerUp={endScreenHold}
              onPointerCancel={endScreenHold}
              onPointerLeave={() => { if (screenHolding) endScreenHold(); }}
            >
              Release to stop
            </QuietButton>
          ) : (
            <QuietButton onClick={() => void stop()}>Stop and write it down</QuietButton>
          )
        ) : null}
        <PillPreview appIcon={appIcon} state={working ? "transcribing" : "listening"} scale={1.3} />
      </section>
    );
  }

  const done = holdToTalk ? "Let go when you’re done." : "Press it again when you’re done.";
  return (
    <section className="flex w-[600px] flex-col items-center gap-[30px]">
      <FrameHeading
        title="Say your first words"
        line={`${holdToTalk ? "Hold" : "Press"} your shortcut and ${language === "en" ? "read the line" : "start talking"}. ${done}`}
      />
      <FrameKeys caps={caps} />
      {micOff ? (
        <div role="alert" className="flex items-center gap-3 self-stretch rounded-[14px] bg-warn-bg px-4 py-3 text-left text-sm text-warn">
          <MicOff aria-hidden="true" className="size-5 shrink-0" />
          <p className="flex-1">The microphone is off for Voicetypr, so it can’t hear you yet. Switch it on, then come straight back.</p>
          <GetHelpButton problem="microphone-permission" />
          <SecondaryButton onClick={() => void onAllowMicrophone()}>
            {isMacOS ? "Open System Settings" : "Open Privacy settings"}
          </SecondaryButton>
        </div>
      ) : null}
      {problem && !micOff ? (
        <div role="alert" className="flex items-center gap-3 self-stretch rounded-[14px] bg-warn-bg px-4 py-3 text-left text-sm text-warn">
          <p className="flex-1">{problem}</p>
          <GetHelpButton problem="first-try" />
          <SecondaryButton
            onClick={() => {
              if (!holdToTalk) return void start("click");
              dismissProblem();
              document.getElementById("try-hold")?.focus();
            }}
          >
            Try again
          </SecondaryButton>
        </div>
      ) : null}
      <PracticeNote>
        <p className="text-[15px] text-muted-foreground">{samplePhrase(language)}</p>
      </PracticeNote>
      {clickToTalk && !working && !paused ? (
        holdToTalk ? (
          <QuietButton
            id="try-hold"
            onPointerDown={beginScreenHold}
            onPointerUp={endScreenHold}
            onPointerCancel={endScreenHold}
            onPointerLeave={() => { if (screenHolding) endScreenHold(); }}
            onKeyDown={(event) => {
              if ((event.key === " " || event.key === "Enter") && !event.repeat) {
                event.preventDefault();
                beginScreenHold();
              }
            }}
            onKeyUp={(event) => { if (event.key === " " || event.key === "Enter") void stop(); }}
          >
            Or press and hold here
          </QuietButton>
        ) : (
          <QuietButton onClick={() => void (listening ? stop() : start("click"))}>Or click here to talk</QuietButton>
        )
      ) : null}
    </section>
  );
}

function NoSound({ onRetry }: { onRetry: () => void }) {
  const { settings, refreshSettings, inSaveQueue, adoptSaved } = useSettings();
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const choose = async (deviceName: string | undefined) => {
    const save = async () => {
      const name = deviceName ?? null;
      try {
        await invoke("set_audio_device", { deviceName: name });
      } catch (err) {
        const saved = await invoke<AppSettings>("get_settings");
        if ((saved.selected_microphone ?? null) !== name) throw err;
      }
      adoptSaved?.({ selected_microphone: name });
    };
    setSaving(true);
    setError(null);
    try {
      await (inSaveQueue ? inSaveQueue(save) : save());
      if (!adoptSaved) await refreshSettings();
    } catch {
      setError("Could not switch microphone. Try again.");
    } finally {
      setSaving(false);
    }
  };
  return (
    <section className="flex w-[560px] flex-col items-center gap-[30px]">
      <FrameHeading title="We didn’t hear anything" line="The mic is on, but no sound reached Voicetypr. Pick the one you are speaking into." />
      <div className="flex flex-col items-center gap-4 self-stretch rounded-[14px] border border-border bg-card p-5">
        <Tag>No audio detected</Tag>
        <label className="flex w-full flex-col gap-2 text-sm font-medium text-foreground">
          Choose mic
          <MicrophoneSelection value={settings?.selected_microphone || undefined} disabled={saving} className="h-11 w-full rounded-[10px] px-3.5 text-[15px]" onValueChange={(value) => void choose(value)} />
        </label>
        {error ? <p role="alert" className="text-sm text-destructive">{error}</p> : null}
      </div>
      <PrimaryButton onClick={onRetry}>Try again</PrimaryButton>
      <GetHelpButton problem="microphone" />
    </section>
  );
}
