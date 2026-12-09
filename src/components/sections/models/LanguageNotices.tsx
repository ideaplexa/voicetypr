import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/settings/SettingsButton";
import { languageName, machineName, type PendingLanguage } from "@/lib/engine-switch";
import { Languages } from "lucide-react";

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
