import { invoke } from "@tauri-apps/api/core";
import { ArrowRight } from "lucide-react";
import { useEffect, type ReactNode } from "react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { useModelManagementContext } from "@/contexts/ModelManagementContext";
import { useReadiness } from "@/contexts/ReadinessContext";
import { useSettings } from "@/contexts/SettingsContext";
import { isMacOS } from "@/lib/platform";
import { useWritingSettings } from "@/state/writingSettings";

const ULTRA_ID = "parakeet-ultra";

export interface WhatsNewActions {
  onOpenTranscription(): void;
  onOpenCommandLine(): void;
  onOpenCapabilities(): void;
}

function Row({ title, line, children }: { title: string; line: string; children: ReactNode }) {
  return (
    <li className="flex items-center gap-3 px-3 py-2">
      <div className="min-w-0 flex-1">
        <p className="text-[13px] font-medium text-foreground">{title}</p>
        <p className="text-xs text-muted-foreground">{line}</p>
      </div>
      {children}
    </li>
  );
}

const Quiet = ({ children }: { children: ReactNode }) => (
  <span className="shrink-0 px-2 text-xs font-medium text-sage">{children}</span>
);

/** Mounted only while What's new is open. Every action but voice editing closes the dialog first. */
export function TryWhatsNew({ actions, onClose }: { actions: WhatsNewActions; onClose(): void }) {
  const { settings, updateSettings } = useSettings();
  const { remoteSelected } = useReadiness();
  const { models } = useModelManagementContext();
  const writingLoaded = useWritingSettings((state) => state.loaded);
  const editingOn = useWritingSettings((state) => state.settings.editing_commands);
  const loadWriting = useWritingSettings((state) => state.load);
  const updateWriting = useWritingSettings((state) => state.update);
  useEffect(() => { void loadWriting(); }, [loadWriting]);

  // Absent where this computer can't run it, so the row is not offered there.
  const ultra = models[ULTRA_ID];
  const ultraActive = Boolean(ultra?.downloaded) && !remoteSelected && settings?.current_model === ULTRA_ID;

  const go = (open: () => void) => {
    onClose();
    open();
  };
  const switchToUltra = async () => {
    go(actions.onOpenTranscription);
    try {
      if (remoteSelected) await invoke("set_active_remote_server", { serverId: null });
      await updateSettings({ current_model: ULTRA_ID, current_model_engine: "parakeet" });
    } catch {
      toast.error("Couldn't switch the model. Pick it in Transcription.");
    }
  };

  return (
    <section aria-labelledby="try-whats-new" className="flex min-h-0 min-w-0 flex-col items-start gap-1.5 overflow-y-auto">
      <h3 id="try-whats-new" className="text-[13px] font-semibold text-foreground">Try what&apos;s new</h3>
      <ul className="w-full shrink-0 divide-y divide-border rounded-[10px] border border-border">
        <Row title="Say “scratch that”" line="Take back a sentence by voice while you dictate.">
          {writingLoaded && editingOn ? (
            <Quiet>On</Quiet>
          ) : (
            <Button variant="outline" size="sm" disabled={!writingLoaded} onClick={() => updateWriting({ editing_commands: true })}>Turn on</Button>
          )}
        </Row>
        {ultra ? (
          <Row title="Parakeet Ultra" line={`Fast, higher-accuracy speech on this ${isMacOS ? "Mac" : "PC"}, 25 languages.`}>
            {ultraActive ? (
              <Quiet>Active</Quiet>
            ) : ultra.downloaded ? (
              <Button variant="outline" size="sm" onClick={() => void switchToUltra()}>Switch to it</Button>
            ) : (
              // Opens Transcription only; the download stays the user's own click there.
              <Button variant="outline" size="sm" onClick={() => go(actions.onOpenTranscription)}>Get the model</Button>
            )}
          </Row>
        ) : null}
        <Row title="Connect your AI agent (MCP)" line="Install the voicetypr command, then run voicetypr mcp.">
          <Button variant="outline" size="sm" onClick={() => go(actions.onOpenCommandLine)}>Set up</Button>
        </Row>
      </ul>
      <Button variant="link" size="sm" className="h-auto shrink-0 px-0 text-sage" onClick={() => go(actions.onOpenCapabilities)}>
        See everything Voicetypr can do <ArrowRight className="size-3.5" />
      </Button>
    </section>
  );
}
