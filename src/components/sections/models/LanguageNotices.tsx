import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/settings/SettingsButton";
import { languageName, machineName, type PendingLanguage } from "@/lib/engine-switch";
import { Languages } from "lucide-react";
import { displayLanguageName } from "@/lib/language-names";
import { useState } from "react";

const AUTOMATIC_OFFER_KEY = "voicetypr.automatic-language-offer-dismissed";
const MIXED_SPEECH_KEY = "voicetypr.mixed-speech-note-dismissed";

function readDismissed(key: string) {
  try {
    return localStorage.getItem(key) === "1";
  } catch {
    return false;
  }
}

function markDismissed(key: string) {
  try {
    localStorage.setItem(key, "1");
  } catch {
    /* Private windows can refuse storage; the notice simply returns next time. */
  }
}

export function dismissAutomaticOffer() {
  markDismissed(AUTOMATIC_OFFER_KEY);
}

export function dismissMixedSpeechNote() {
  markDismissed(MIXED_SPEECH_KEY);
}

/** The one-time offer for people who already ticked several languages before Automatic existed. */
export function AutomaticOffer({
  names,
  onEnable,
  onDismiss,
}: {
  names: readonly string[];
  onEnable: () => void;
  onDismiss: () => void;
}) {
  const listed =
    names.length < 2
      ? (names[0] ?? "")
      : `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
  return (
    <Alert data-testid="automatic-offer" role="region" className="mb-1 rounded-[14px] border-0 px-4 py-[14px] [&>svg]:text-sage">
      <Languages />
      <AlertTitle>You speak {listed}. Switch between them automatically?</AlertTitle>
      <AlertDescription className="text-[13px] leading-normal">
        <div className="mt-3.5 flex flex-wrap gap-2">
          <Button variant="outline" size="sm" className="bg-muted/40 text-foreground" onClick={onEnable}>
            Turn on Automatic
          </Button>
          <Button variant="ghost" size="sm" onClick={onDismiss}>
            Dismiss
          </Button>
        </div>
      </AlertDescription>
    </Alert>
  );
}

/** Honest note for local English + Bangla/Hindi users: pauses switch, mixed sentences don't. */
export function MixedSpeechNote({
  cloudAllowed,
  onKeepLocal,
  onSetupSoniox,
}: {
  cloudAllowed: boolean;
  onKeepLocal: () => void;
  onSetupSoniox: () => void;
}) {
  const text = cloudAllowed
    ? "Switching languages between sentences works on this computer. Short English phrases inside a Bangla/Hindi sentence can be missed. Soniox handles mixed sentences better, but sends audio to the cloud."
    : "Switching languages between sentences works on this computer. Short English phrases inside a Bangla/Hindi sentence can be missed.";
  return (
    <Alert data-testid="mixed-speech-note" role="note" className="mb-1 rounded-[14px] border-0 px-4 py-[14px] [&>svg]:text-sage">
      <Languages />
      <AlertDescription className="text-[13px] leading-normal text-wrap">
        <p>{text}</p>
        <div className="mt-3.5 flex flex-wrap gap-2">
          <Button variant="outline" size="sm" className="bg-muted/40 text-foreground" onClick={onKeepLocal}>
            Keep local
          </Button>
          {cloudAllowed ? (
            <Button variant="ghost" size="sm" onClick={onSetupSoniox}>
              Set up Soniox
            </Button>
          ) : null}
        </div>
      </AlertDescription>
    </Alert>
  );
}

/**
 * The two one-time Transcription notices: the offer to existing multi-language
 * users, and the mixed-speech note for local English + Bangla/Hindi users.
 */
export function AutomaticLanguageNotices({
  spokenLanguages,
  speechLanguage,
  localModel,
  cloudAllowed,
  onEnableAutomatic,
  onSetupSoniox,
}: {
  spokenLanguages: readonly string[];
  speechLanguage: string;
  localModel: boolean;
  cloudAllowed: boolean;
  onEnableAutomatic: () => void;
  onSetupSoniox: () => void;
}) {
  // Re-read on every render: Undo writes the key from outside this component.
  const [, refresh] = useState(0);
  const offerDismissed = readDismissed(AUTOMATIC_OFFER_KEY);
  const mixedDismissed = readDismissed(MIXED_SPEECH_KEY);
  const names = spokenLanguages.map(displayLanguageName);
  const showOffer = spokenLanguages.length >= 2 && speechLanguage !== "auto" && !offerDismissed;
  const showMixed =
    localModel &&
    spokenLanguages.includes("en") &&
    (spokenLanguages.includes("bn") || spokenLanguages.includes("hi")) &&
    !mixedDismissed;
  if (!showOffer && !showMixed) return null;
  return (
    <>
      {showOffer ? (
        <AutomaticOffer
          names={names}
          onEnable={() => {
            dismissAutomaticOffer();
            refresh((value) => value + 1);
            onEnableAutomatic();
          }}
          onDismiss={() => {
            dismissAutomaticOffer();
            refresh((value) => value + 1);
          }}
        />
      ) : null}
      {showMixed ? (
        <MixedSpeechNote
          cloudAllowed={cloudAllowed}
          onKeepLocal={() => {
            dismissMixedSpeechNote();
            refresh((value) => value + 1);
          }}
          onSetupSoniox={() => {
            dismissMixedSpeechNote();
            refresh((value) => value + 1);
            onSetupSoniox();
          }}
        />
      ) : null}
    </>
  );
}

export interface ModelLanguageNotice {
  title: string;
  description: string;
  progress?: number;
  actions?: { label: string; run: () => void; secondary?: boolean }[];
}

export function LanguageNoticeCard({ notice, kind }: { notice: ModelLanguageNotice; kind: "engine-switch" | "language" }) {
  return (
    <Alert data-testid={`${kind}-notice`} role={notice.progress === undefined ? "alert" : "group"} className="mb-1 rounded-[14px] border-0 px-4 py-[14px] [&>svg]:text-sage">
      <Languages />
      <AlertTitle>{notice.title}</AlertTitle>
      <AlertDescription className="text-[13px] leading-normal text-wrap [&_p:not(:last-child)]:mb-0">
        {notice.progress !== undefined && (
          <div role="progressbar" aria-label="Download progress" aria-valuenow={notice.progress} className="my-2 h-1 overflow-hidden rounded-full bg-muted">
            <div className="h-full rounded-full bg-sage" style={{ width: `${notice.progress}%` }} />
          </div>
        )}
        <p>{notice.description}</p>
        {notice.actions?.length ? (
          <div className="mt-3.5 flex flex-wrap gap-2">
            {notice.actions.map(({ label, run, secondary }) => (
              <Button key={label} variant={secondary ? "ghost" : "outline"} size="sm" className={secondary ? "" : "bg-muted/40 text-foreground"} onClick={run}>{label}</Button>
            ))}
          </div>
        ) : null}
      </AlertDescription>
    </Alert>
  );
}

export function pendingLanguageNotice(
  request: PendingLanguage,
  size: string | null,
  progress: number,
  start: () => void,
  cancel: () => void,
  seeCloud: () => void,
): ModelLanguageNotice {
  const language = languageName(request.language);
  const from = request.from.label;
  const target = request.download?.label;
  if (target && request.downloading) {
    const percent = Math.max(0, Math.min(100, Math.round(progress)));
    return {
      title: `Downloading ${target} for ${language} · ${percent}%`,
      description: `You keep dictating in ${languageName(request.from_language)} with ${from} until it finishes.`,
      progress: percent,
      actions: [{ label: "Cancel download", run: cancel }],
    };
  }
  const title = `No model on this ${machineName()} can transcribe ${language}`;
  if (!target) {
    if (request.guidance === "cloud") {
      return {
        title,
        description: `No on-device model transcribes ${language} well enough. Cloud models can.`,
        actions: [{ label: "See cloud models", run: seeCloud }],
      };
    }
    return { title, description: `Voicetypr has no recommended model for ${language} on this ${machineName()}.` };
  }
  return {
    title,
    description: `${from} can't. ${target} can${size ? `, and it's ${size}` : ""}.${request.guidance === "slow" ? " It will be slow on this PC." : ""}`,
    actions: [{ label: `Download ${target}`, run: start }],
  };
}
