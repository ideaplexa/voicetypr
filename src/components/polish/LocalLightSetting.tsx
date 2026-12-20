import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Download, Trash2, Wrench, X } from "lucide-react";
import { toast } from "sonner";
import { Badge } from "@/components/ui/badge";
import { Spinner } from "@/components/ui/spinner";
import { Button } from "@/components/settings/SettingsButton";
import { SettingsCard, SettingRow } from "@/components/settings/settings-ui";
import { Switch } from "@/components/settings/SettingsSwitch";
import { useTauriEvent } from "@/hooks/useTauriEvent";
import { createLogger } from "@/lib/logger";
import { cn } from "@/lib/utils";
import type { LocalLightDeliveryState, LocalLightStatus } from "@/types";

const log = createLogger("local-light");
const EVENT = "local-light-delivery-changed";

function sizeLabel(bytes: number): string {
  if (bytes >= 1_000_000_000) return `${(bytes / 1_000_000_000).toFixed(1)} GB`;
  return `${Math.round(bytes / 1_000_000)} MB`;
}

function downloading(state: LocalLightDeliveryState): { received: number; total: number } | null {
  return state.state === "downloading" ? state : null;
}

function stateLabel(status: LocalLightStatus | null): string {
  if (!status) return "Checking";
  switch (status.state.state) {
    case "downloading":
      return "Downloading";
    case "ready":
      return "Ready";
    case "needs_repair":
      return "Needs repair";
    case "not_installed":
      return "Not installed";
    case "unavailable":
      return "Not published";
    case "unsupported":
      return "Unsupported";
    case "cancelled":
      return "Cancelled";
    case "failed":
      return "Failed";
    default:
      return "Checking";
  }
}

function stateTone(status: LocalLightStatus | null): string {
  if (!status) return "bg-muted text-muted-foreground";
  return status.state.state === "ready"
    ? "bg-sage-bg text-sage"
    : status.state.state === "needs_repair" || status.state.state === "failed"
      ? "bg-destructive/10 text-destructive"
      : "bg-muted text-muted-foreground";
}

/** Local Light install, repair, and opt-in control. The backend remains the source of truth. */
export function LocalLightSetting({
  onStatusChange,
}: {
  onStatusChange?: (status: LocalLightStatus) => void;
}) {
  const [status, setStatus] = useState<LocalLightStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [loadFailed, setLoadFailed] = useState(false);

  useEffect(() => {
    if (status) onStatusChange?.(status);
  }, [onStatusChange, status]);

  const loadStatus = useCallback(async () => {
    try {
      const next = await invoke<LocalLightStatus>("get_local_light_status");
      setStatus(next);
      setLoadFailed(false);
    } catch (error) {
      log.error("Failed to load Local Light status:", error);
      setLoadFailed(true);
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    invoke<LocalLightStatus>("get_local_light_status")
      .then((next) => {
        if (cancelled) return;
        setStatus(next);
        setLoadFailed(false);
      })
      .catch((error) => {
        if (cancelled) return;
        log.error("Failed to load Local Light status:", error);
        setLoadFailed(true);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useTauriEvent<LocalLightDeliveryState>(EVENT, (state) => {
    setStatus((current) => (current ? { ...current, state } : current));
  });

  const run = useCallback(async (command: string, failure: string) => {
    setBusy(true);
    try {
      const next = await invoke<LocalLightStatus>(command);
      setStatus(next);
    } catch (error) {
      log.error(`${failure}:`, error);
      toast.error(failure);
      await loadStatus();
    } finally {
      setBusy(false);
    }
  }, [loadStatus]);

  const cancel = useCallback(async () => {
    try {
      await invoke("cancel_local_light_download");
    } catch (error) {
      log.error("Couldn’t cancel the Local Light download:", error);
      toast.error("Couldn’t cancel the download.");
    }
  }, []);

  if (!status) {
    if (loadFailed) {
      return (
        <SettingsCard title="Local Light" description="On-device cleanup could not be checked.">
          <div className="flex flex-wrap items-center justify-between gap-3 border-t border-border py-3">
            <p className="text-xs text-muted-foreground">
              Local Light status could not be loaded.
            </p>
            <Button size="sm" variant="ghost" onClick={() => void loadStatus()}>
              Try again
            </Button>
          </div>
        </SettingsCard>
      );
    }
    return (
      <SettingsCard title="Local Light" description="On-device cleanup is being checked.">
        <div className="flex items-center gap-2 border-t border-border py-3 text-xs text-muted-foreground">
          <Spinner className="size-3" /> Checking Local Light…
        </div>
      </SettingsCard>
    );
  }

  const progress = downloading(status.state);
  const installed = status.state.state === "ready" || status.state.state === "needs_repair";
  const displayedSize = status.model_size || status.installed_size;
  const canDownload = status.supported && status.published && !busy;
  const downloadState = status.state.state === "not_installed";
  const repairState =
    status.state.state === "needs_repair" ||
    status.state.state === "failed" ||
    status.state.state === "cancelled";

  return (
    <SettingsCard
      title="Local Light"
      description="On-device punctuation, casing, and safe filler cleanup."
      action={
        <Badge variant="secondary" className={cn("font-medium", stateTone(status))}>
          {stateLabel(status)}
        </Badge>
      }
    >
      <SettingRow
        title="Use Local Light"
        description="Use the verified local model for Clean dictation when no cloud or agent provider is ready."
        htmlFor="local-light-enabled"
        control={
          <Switch
            id="local-light-enabled"
            checked={status.enabled}
            disabled={!status.supported || busy}
            onCheckedChange={(enabled) => {
              setBusy(true);
              invoke<LocalLightStatus>("set_local_light_enabled", { enabled })
                .then(setStatus)
                .catch((error) => {
                  log.error("Couldn’t save the Local Light setting:", error);
                  toast.error("Couldn’t save the Local Light setting.");
                  void loadStatus();
                })
                .finally(() => setBusy(false));
            }}
            aria-label="Use Local Light"
          />
        }
      />
      <div className="border-t border-border py-3">
        <div className="flex flex-wrap items-center gap-3">
          <div className="min-w-0 flex-1">
            <p className="text-[13px] font-medium text-foreground">
              {status.platform === "windows_x64"
                ? "Windows x64 tagger"
                : status.platform === "macos"
                  ? "Apple Silicon Core ML tagger"
                  : "Local Light tagger"}
              {displayedSize > 0 ? ` · ${sizeLabel(displayedSize)}` : ""}
            </p>
            <p className="mt-0.5 text-xs text-muted-foreground">
              {status.state.state === "unavailable"
                ? "Download not published yet — weights will be hosted on Hugging Face."
                : status.state.state === "unsupported"
                  ? "Local Light requires Apple Silicon macOS or Windows x64."
                  : progress
                    ? `Downloading ${Math.min(100, Math.round((progress.received / Math.max(progress.total, 1)) * 100))}% of ${sizeLabel(progress.total)}`
                    : status.state.state === "ready"
                      ? "Verified files are stored on this device."
                      : status.state.state === "needs_repair"
                        ? status.published
                          ? "Some pinned files are missing or corrupted. Repair or delete them before use."
                          : "Some pinned files are missing or corrupted. Delete them and reinstall Local Light when the download is published."
                        : "Downloaded once, verified by pinned SHA-256 hashes before use."}
            </p>
          </div>
          {progress ? (
            <Button size="sm" variant="ghost" onClick={() => void cancel()}>
              <X className="size-3.5" /> Cancel
            </Button>
          ) : repairState ? (
            <Button
              size="sm"
              variant="ghost"
              disabled={!canDownload}
              onClick={() => void run("download_local_light_model", "Couldn’t repair Local Light.")}
            >
              <Wrench className="size-3.5" /> Repair
            </Button>
          ) : downloadState || status.state.state === "unavailable" ? (
            <Button
              size="sm"
              variant="ghost"
              disabled={!canDownload || status.state.state === "unavailable"}
              onClick={() =>
                void run("download_local_light_model", "Couldn’t download Local Light.")
              }
            >
              <Download className="size-3.5" /> Download
            </Button>
          ) : null}
          {installed && !progress ? (
            <Button
              size="sm"
              variant="ghost"
              disabled={busy}
              onClick={() => void run("delete_local_light_model", "Couldn’t delete Local Light.")}
            >
              <Trash2 className="size-3.5" /> Delete
            </Button>
          ) : null}
        </div>
        <p className="mt-3 rounded-[10px] bg-muted/60 px-3 py-2 text-xs leading-relaxed text-muted-foreground">
          Private by design: Local Light runs entirely on this device. Dictated text is never sent
          to the cloud, and cleanup never rewrites meaning.
        </p>
      </div>
    </SettingsCard>
  );
}
