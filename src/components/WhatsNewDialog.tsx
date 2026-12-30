import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import Markdown from "react-markdown";
import { ArrowUpRight } from "lucide-react";
import { Button } from "@/components/ui/button";
import { buttonVariants } from "@/components/ui/button-variants";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { TryWhatsNew, type WhatsNewActions } from "@/components/whats-new/TryWhatsNew";
import { openReleaseLink, releaseHighlights, releasePageUrl } from "@/lib/releaseNotes";
import { cn } from "@/lib/utils";

interface ReleaseNotes {
  version: string;
  body: string | null;
}

interface WhatsNewDialogProps {
  version: string | null;
  /** Shown right after an update installed, rather than opened from Help. */
  justUpdated?: boolean;
  /** Shows "Try what's new" when the caller can navigate. */
  actions?: WhatsNewActions;
  onClose(): void;
}

export function WhatsNewDialog({ version, justUpdated = false, actions, onClose }: WhatsNewDialogProps) {
  const dialogRef = useRef<HTMLDivElement>(null);
  const [lastShown, setLastShown] = useState<{ version: string; justUpdated: boolean } | null>(
    version ? { version, justUpdated } : null,
  );
  if (
    version &&
    (lastShown?.version !== version || lastShown.justUpdated !== justUpdated)
  ) {
    setLastShown({ version, justUpdated });
  }
  const displayVersion = version ?? lastShown?.version ?? null;
  const displayJustUpdated = version ? justUpdated : (lastShown?.justUpdated ?? justUpdated);
  const [result, setResult] = useState<{ requested: string; notes: ReleaseNotes | null } | null>(
    null,
  );
  useEffect(() => {
    if (!version) return;
    let active = true;
    void invoke<ReleaseNotes>("get_release_notes")
      .then((notes) => {
        if (active) setResult({ requested: version, notes });
      })
      .catch(() => {
        if (active) setResult({ requested: version, notes: null });
      });
    return () => {
      active = false;
    };
  }, [version]);
  const loaded = displayVersion !== null && result?.requested === displayVersion;
  const notes = loaded ? result?.notes : null;
  const normalizedVersion = displayVersion?.replace(/^v/, "") ?? "";
  const highlights =
    displayVersion !== null && notes?.version.replace(/^v/, "") === normalizedVersion
      ? releaseHighlights(notes?.body)
      : null;
  const url = releasePageUrl(displayVersion ?? "");

  return (
    <Dialog open={Boolean(version)} onOpenChange={(open) => { if (!open) onClose(); }}>
      <DialogContent
        ref={dialogRef}
        initialFocus={dialogRef}
        className="flex max-h-[85dvh] min-w-0 flex-col sm:max-w-lg"
      >
        <DialogHeader>
          <DialogTitle className={displayJustUpdated ? "pr-8 leading-snug" : undefined}>
            {displayJustUpdated ? `Updated to Voicetypr ${normalizedVersion}` : "What's new"}
          </DialogTitle>
          <DialogDescription>
            {displayJustUpdated ? "What's new in this release" : `Voicetypr ${normalizedVersion}`}
          </DialogDescription>
        </DialogHeader>
        <div
          role="region"
          aria-label="Release highlights"
          tabIndex={0}
          className={cn(
            actions ? "max-h-[28vh]" : "max-h-[45vh]",
            "min-h-0 min-w-0 overflow-x-hidden overflow-y-auto break-words text-sm leading-relaxed outline-offset-4 focus-visible:outline-2 focus-visible:outline-ring [&_h1]:text-lg [&_h2]:text-base [&_h3]:font-semibold [&_p]:my-3 [&_ul]:list-disc [&_ul]:space-y-2 [&_ul]:pl-5 [&_ol]:list-decimal [&_ol]:pl-5 [&_a]:text-sage [&_a]:underline [&_pre]:overflow-x-auto",
          )}
        >
          {!loaded ? (
            <p role="status">Loading highlights…</p>
          ) : highlights ? (
            <Markdown
              skipHtml
              components={{
                img: () => null,
                a: ({ href, children }) =>
                  href?.startsWith("https://") ? (
                    <a
                      href={href}
                      onClick={(event) => {
                        event.preventDefault();
                        void openReleaseLink(href);
                      }}
                    >
                      {children}
                    </a>
                  ) : <span>{children}</span>,
              }}
            >
              {highlights}
            </Markdown>
          ) : (
            <p>This update includes fixes and improvements.</p>
          )}
        </div>
        {actions ? <TryWhatsNew actions={actions} onClose={onClose} /> : null}
        <DialogFooter className="shrink-0 sm:items-center sm:justify-between">
          <a
            href={url}
            className={buttonVariants({ variant: "link" })}
            onClick={(event) => {
              event.preventDefault();
              void openReleaseLink(url);
            }}
          >
            Full changelog <ArrowUpRight className="size-4" />
          </a>
          <Button onClick={onClose}>Done</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
