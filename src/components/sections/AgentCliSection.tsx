import { Button } from "@/components/settings/SettingsButton";
import { Switch } from "@/components/settings/SettingsSwitch";
import { useSettings } from "@/contexts/SettingsContext";
import { createLogger } from "@/lib/logger";
import { isWindows } from "@/lib/platform";
import { invoke } from "@tauri-apps/api/core";
import { Check, Copy, Loader2, RefreshCw } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { toast } from "sonner";
import { SettingsPaneCard, SettingsPaneRow } from "@/components/settings/settings-ui";

const log = createLogger("cli-tool");

interface CliToolStatus {
  installed: boolean;
  manageable: boolean;
  path: string | null;
  app_version: string;
  command_version: string | null;
  compatible: boolean;
  detail: string | null;
}

const AGENT_PROMPT = `Use Voicetypr for local audio transcription.

When I give you an audio file, run:
voicetypr transcribe --file <file> --json

Read the JSON response, use the transcript for the task I requested, and report any CLI error exactly. Do not upload the audio to another service unless I explicitly ask.${
  isWindows
    ? "\n\nIn PowerShell, run it as `cmd /c voicetypr ...` so the shell waits for the result and the exit code."
    : ""
}`;

/**
 * Surfaces the `voicetypr` command-line tool: install/remove status and a
 * small recipe of example invocations. Installability is driven entirely by
 * the backend's `manageable` flag, so this stays platform-agnostic.
 */
export function AgentCliSection() {
  const { settings, updateSettings } = useSettings();
  const [status, setStatus] = useState<CliToolStatus | null>(null);
  const [pending, setPending] = useState<"install" | "repair" | "uninstall" | "refresh" | null>(
    null,
  );
  const [promptCopied, setPromptCopied] = useState(false);

  const refresh = useCallback(async (showError = false) => {
    setPending("refresh");
    try {
      setStatus(await invoke<CliToolStatus>("cli_tool_status"));
    } catch (error) {
      log.error("Failed to read CLI tool status:", error);
      if (showError) toast.error("Failed to refresh CLI health.");
    } finally {
      setPending(null);
    }
  }, []);

  useEffect(() => {
    const timeoutId = window.setTimeout(() => {
      void refresh();
    }, 0);
    return () => window.clearTimeout(timeoutId);
  }, [refresh]);

  const install = async () => {
    setPending("install");
    try {
      const next = await invoke<CliToolStatus>("install_cli_tool");
      setStatus(next);
      if (next.installed && next.compatible) {
        toast.success("voicetypr CLI installed. Open a new terminal to use it.");
      } else {
        toast.error("Could not install the voicetypr CLI.");
      }
    } catch (error) {
      log.error("Failed to install CLI tool:", error);
      toast.error("Failed to install the voicetypr CLI.");
    } finally {
      setPending(null);
    }
  };

  const repair = async () => {
    setPending("repair");
    try {
      const next = await invoke<CliToolStatus>("repair_cli_tool");
      setStatus(next);
      if (next.compatible) {
        toast.success("voicetypr CLI now matches this app.");
      } else {
        toast.error("Could not repair the voicetypr CLI.");
      }
    } catch (error) {
      log.error("Failed to repair CLI tool:", error);
      toast.error("Failed to repair the voicetypr CLI.");
    } finally {
      setPending(null);
    }
  };

  const uninstall = async () => {
    setPending("uninstall");
    try {
      const next = await invoke<CliToolStatus>("uninstall_cli_tool");
      setStatus(next);
      if (!next.installed) {
        toast.success("voicetypr CLI removed.");
      } else {
        toast.error("Could not remove the voicetypr CLI.");
      }
    } catch (error) {
      log.error("Failed to uninstall CLI tool:", error);
      toast.error("Failed to remove the voicetypr CLI.");
    } finally {
      setPending(null);
    }
  };

  const manageable = status?.manageable ?? false;
  const installed = status?.installed ?? false;
  const compatible = status?.compatible ?? false;
  const busy = pending !== null;

  const copyAgentPrompt = async () => {
    try {
      await navigator.clipboard.writeText(AGENT_PROMPT);
      setPromptCopied(true);
      toast.success("Agent prompt copied");
      window.setTimeout(() => setPromptCopied(false), 2000);
    } catch (error) {
      log.error("Failed to copy agent prompt:", error);
      toast.error("Failed to copy agent prompt");
    }
  };

  return (
    <div className="space-y-3">
      <SettingsPaneCard title="Terminal">
        <SettingsPaneRow
          title="voicetypr command"
          description={
            status === null
              ? "Checking…"
              : !installed
                ? "Not installed"
                : compatible
                  ? "Installed and working"
                  : "Needs an update"
          }
          control={
            <div className="flex items-center gap-1">
              {manageable ? (
                installed ? (
                  <>
                    <Button variant="outline" size="sm" onClick={repair} disabled={busy}>
                      {pending === "repair" ? <Loader2 className="animate-spin" /> : null}
                      {compatible ? "Repair" : "Update"}
                    </Button>
                    <Button variant="ghost" size="sm" onClick={uninstall} disabled={busy}>
                      Remove
                    </Button>
                  </>
                ) : (
                  <Button size="sm" onClick={install} disabled={busy}>
                    Install
                  </Button>
                )
              ) : null}
              <Button
                variant="ghost"
                size="icon-sm"
                aria-label="Refresh CLI health"
                onClick={() => void refresh(true)}
                disabled={busy}
              >
                <RefreshCw className={pending === "refresh" ? "animate-spin" : ""} />
              </Button>
            </div>
          }
        />
        {settings ? (
          <SettingsPaneRow
            title="Let scripts start dictation"
            description="Lets the voicetypr dictate command, Shortcuts and scripts start and stop a dictation."
            control={
              <Switch
                aria-label="Let scripts start dictation"
                checked={settings.allow_cli_dictation ?? false}
                onCheckedChange={(checked) =>
                  void updateSettings({ allow_cli_dictation: checked })
                }
              />
            }
          />
        ) : null}
        {status?.manageable === false && !status.detail ? (
          <p className="border-t border-border py-2 text-xs text-muted-foreground">
            CLI management is unavailable on this platform.
          </p>
        ) : null}
        {isWindows && status?.manageable ? (
          <p className="border-t border-border py-2 text-xs text-muted-foreground">
            In PowerShell, run <code>cmd /c voicetypr …</code> so the shell waits for the result and
            sets the exit code. Command Prompt works as is.
          </p>
        ) : null}
        {status?.detail ? (
          <p className="border-t border-border py-2 text-xs text-muted-foreground">
            {status.detail}
          </p>
        ) : null}
      </SettingsPaneCard>
      <SettingsPaneCard title="Agents">
        {settings ? (
          <SettingsPaneRow
            title="Let agents read my last recording"
            description="Local coding agents can transcribe your latest saved dictation again and read the text."
            control={
              <Switch
                aria-label="Let agents read my last recording"
                checked={settings.allow_agent_audio_access ?? false}
                onCheckedChange={(checked) =>
                  void updateSettings({ allow_agent_audio_access: checked })
                }
              />
            }
          />
        ) : null}
        <SettingsPaneRow
          title="Give Voicetypr to your agent"
          description="Copy a short prompt that teaches your agent to use the CLI."
          control={
            <Button type="button" variant="outline" size="sm" onClick={copyAgentPrompt}>
              {promptCopied ? <Check /> : <Copy />}
              {promptCopied ? "Copied" : "Copy agent prompt"}
            </Button>
          }
        />
      </SettingsPaneCard>
    </div>
  );
}
