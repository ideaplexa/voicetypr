import { ProviderBrandIcon } from "@/components/icons/BrandMarks";
import { SourceFacts, SourceRow, SourceRowButton } from "@/components/sections/models/SourceRow";
import { Button } from "@/components/settings/SettingsButton";
import { Badge } from "@/components/ui/badge";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Spinner } from "@/components/ui/spinner";
import { localModelMaker } from "@/lib/localModelMaker";
import { getModelDisplayName } from "@/lib/model-display";
import { cn } from "@/lib/utils";
import { RemoteModelControlSnapshot, SpeechModelEngine } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { ask } from "@tauri-apps/plugin-dialog";
import { CircleCheck, Ellipsis, Monitor } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { toast } from "sonner";
import { createLogger } from "@/lib/logger";

const log = createLogger("remote-server-card");

import type { SavedConnection } from "@/types";
export type { SavedConnection } from "@/types";

export interface StatusResponse {
  tls_fingerprint?: string | null;
  status: string;
  version: string;
  model: string;
  name: string;
  machine_id: string;
}

interface RemoteServerCardProps {
  server: SavedConnection;
  isActive: boolean;
  onSelect: (serverId: string) => void;
  onDeselect?: () => void;
  onRemove: (serverId: string) => void;
  onEdit: (server: SavedConnection) => void;
  /** Whether a global refresh is in progress */
  isRefreshing?: boolean;
  /** Refresh saved remote server state after a successful model update */
  onServerUpdated?: () => void | Promise<void>;
  /** Another saved computer has the same name, so the address tells them apart. */
  showAddress?: boolean;
}

/** Computers only share Whisper and Parakeet-engine models, and send just the id. */
function remoteModelEngine(model: string): SpeechModelEngine {
  return /^(parakeet|nemotron|cohere-transcribe)-/.test(model) ? "parakeet" : "whisper";
}

export function ComputerTile() {
  return (
    <span className="flex size-8 shrink-0 items-center justify-center rounded-[8px] border border-border bg-muted/60 text-muted-foreground">
      <Monitor aria-hidden="true" className="size-4" />
    </span>
  );
}

/** The remote computer's model, with its maker's 16 px mark. */
export function RemoteModelFact({ model }: { model: string }) {
  return (
    <span className="inline-flex min-w-0 items-center gap-1.5">
      <ProviderBrandIcon providerId={localModelMaker(model, remoteModelEngine(model))} size={4} />
      <span className="truncate">{getModelDisplayName(model) ?? model}</span>
    </span>
  );
}

function modelOptionKey(name: string, engine: SpeechModelEngine) {
  return `${name}::${engine}`;
}

function parseModelOptionKey(value: string): { name: string; engine: SpeechModelEngine } {
  const separator = value.indexOf("::");
  if (separator === -1) {
    return { name: value, engine: "whisper" };
  }

  return {
    name: value.slice(0, separator),
    engine: value.slice(separator + 2) as SpeechModelEngine,
  };
}

function remoteControlErrorMessage(error: unknown, fallback: string) {
  if (error instanceof Error && error.message.trim()) {
    return error.message;
  }
  if (typeof error === "string" && error.trim()) {
    return error;
  }
  return fallback;
}

function remoteControlUnavailableMessage(error: unknown, fallback: string) {
  const raw = remoteControlErrorMessage(error, fallback);
  if (raw.includes("disabled on this device") || raw.includes("model_control_disabled")) {
    return "The host has not enabled remote model changes.";
  }
  if (raw.includes("requires a sharing password")) {
    return "Add a sharing password on the host so only trusted devices can change the shared model.";
  }
  if (/404|403|unsupported|not found|unavailable/i.test(raw)) {
    return "Remote model changes are not available for this connection.";
  }
  return raw;
}

/** Mounted only for the computer in use while it is online. */
function RemoteTranscriptionModelControl({
  server,
  serverName,
  onUpdated,
}: {
  server: SavedConnection;
  serverName: string;
  onUpdated?: () => void | Promise<void>;
}) {
  const [control, setControl] = useState<RemoteModelControlSnapshot | null>(null);
  const [loading, setLoading] = useState(false);
  const [updating, setUpdating] = useState(false);
  const [fetchError, setFetchError] = useState<string | null>(null);

  const loadControl = useCallback(async () => {
    setLoading(true);
    setFetchError(null);

    try {
      const result = await invoke<RemoteModelControlSnapshot>("get_remote_transcription_control", {
        serverId: server.id,
      });
      setControl(result);
    } catch (error) {
      log.error("Failed to load remote transcription control:", error);
      setControl(null);
      setFetchError(
        remoteControlUnavailableMessage(
          error,
          "Remote model changes are not available for this connection.",
        ),
      );
    } finally {
      setLoading(false);
    }
  }, [server.id]);

  useEffect(() => {
    const timeoutId = window.setTimeout(() => {
      void loadControl();
    }, 0);
    return () => window.clearTimeout(timeoutId);
  }, [loadControl]);

  const selectedValue = useMemo(() => {
    return modelOptionKey(control?.current.id ?? "", control?.current.engine ?? "whisper");
  }, [control?.current.id, control?.current.engine]);

  const handleModelChange = async (value: string) => {
    const { name, engine } = parseModelOptionKey(value);
    if (control?.current.id === name && control.current.engine === engine) {
      return;
    }

    setUpdating(true);
    try {
      await invoke("update_remote_transcription_control", {
        serverId: server.id,
        currentModel: name,
        currentModelEngine: engine,
      });
      toast.success("Remote shared transcription model updated", {
        description: "This device will use the host's updated shared model for remote dictation.",
      });
      await onUpdated?.();
      await loadControl();
    } catch (error) {
      log.error("Failed to update remote transcription control:", error);
      toast.error("Failed to update remote shared transcription model", {
        description: remoteControlUnavailableMessage(error, "The host model could not be changed."),
      });
    } finally {
      setUpdating(false);
    }
  };

  const title = `Model on ${serverName}`;

  if (loading && !control) {
    return (
      <ModelBand>
        <p className="flex items-center gap-2 text-xs text-muted-foreground">
          <Spinner className="size-3" />
          Loading the model on {serverName}…
        </p>
      </ModelBand>
    );
  }

  if (fetchError) {
    return (
      <ModelBand>
        <p className="text-xs font-medium text-foreground">{title}</p>
        <p className="mt-0.5 text-xs text-muted-foreground">{fetchError}</p>
      </ModelBand>
    );
  }

  if (!control) {
    return null;
  }

  const models = control.available;
  const currentLabel =
    control.current.display_name || getModelDisplayName(control.current.id) || control.current.id;
  const hasCurrentOption = models.some(
    (model) => model.id === control.current.id && model.engine === control.current.engine,
  );

  const selectableModels = hasCurrentOption ? models : [control.current, ...models];
  return (
    <ModelBand>
      <div className="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
        <div className="min-w-0">
          <p className="text-xs font-medium text-foreground">{title}</p>
          <p className="text-xs text-muted-foreground">Changes the model {serverName} shares.</p>
        </div>
        <Select
          items={selectableModels.map((model) => ({
            value: modelOptionKey(model.id, model.engine),
            label: model.display_name || getModelDisplayName(model.id) || model.id,
          }))}
          value={selectedValue}
          onValueChange={(value) => {
            if (value != null) void handleModelChange(value);
          }}
          disabled={updating}
        >
          <SelectTrigger className="h-8 w-full sm:w-[200px]" aria-label={title}>
            <SelectValue placeholder={currentLabel} />
          </SelectTrigger>
          <SelectContent>
            {selectableModels.map((model) => {
              const value = modelOptionKey(model.id, model.engine);
              return (
                <SelectItem key={value} value={value}>
                  {model.display_name || getModelDisplayName(model.id) || model.id}
                </SelectItem>
              );
            })}
          </SelectContent>
        </Select>
      </div>
      {updating && (
        <p className="mt-2 flex items-center gap-2 text-xs text-muted-foreground">
          <Spinner className="size-3" />
          Updating the model on {serverName}…
        </p>
      )}
    </ModelBand>
  );
}

/** The borderless band inside the active row, aligned with the computer's name. */
function ModelBand({ children }: { children: React.ReactNode }) {
  return <div className="mr-4 ml-[60px] border-t border-border/70 py-3">{children}</div>;
}

function StatusFact({ dot, warn = false, children }: { dot?: "on" | "off" | "warn"; warn?: boolean; children: React.ReactNode }) {
  return (
    <span className={cn("inline-flex shrink-0 items-center gap-1.5", warn && "text-warn")}>
      {dot ? (
        <span
          aria-hidden="true"
          className={cn(
            "size-1.5 rounded-full",
            dot === "on" ? "bg-sage" : dot === "warn" ? "bg-warn" : "border border-muted-foreground",
          )}
        />
      ) : null}
      {children}
    </span>
  );
}

export function RemoteServerCard({
  server,
  isActive,
  onSelect,
  onDeselect,
  onRemove,
  onEdit,
  isRefreshing = false,
  onServerUpdated,
  showAddress = false,
}: RemoteServerCardProps) {
  const [removing, setRemoving] = useState(false);

  const address = `${server.host}:${server.port}`;
  const displayName = server.name || address;
  const addressShown = showAddress && Boolean(server.name);
  const label = addressShown ? `${displayName} (${address})` : displayName;
  const status = server.status;
  const isSelf = status === "SelfConnection";
  const unverified = status === "Offline" && server.tls === null && !server.plaintext_allowed;

  const handleRemove = async () => {
    setRemoving(true);
    try {
      const confirmed = await ask(
        `${isActive ? "Voicetypr is using this computer now. " : ""}To use it again you'll need its address and password.`,
        { title: `Remove ${displayName}?`, kind: "warning", okLabel: "Remove", cancelLabel: "Keep" },
      );
      if (!confirmed) return;
      await onRemove(server.id);
    } finally {
      setRemoving(false);
    }
  };

  const handleEdit = () => onEdit(server);

  // Status is informational: every computer but this one stays selectable. A fix
  // takes Use's place in the row, and Use moves into the menu.
  const fix =
    status === "AuthFailed"
      ? { text: "Edit password", label: `Edit password for ${label}` }
      : status === "IdentityChanged" || unverified
        ? { text: "Verify", label: `Verify ${label}` }
        : null;
  const useInMenu = !isActive && (status === "AuthFailed" || status === "IdentityChanged");

  const statusFact = (() => {
    switch (status) {
      case "Online":
        return <StatusFact dot="on">Online</StatusFact>;
      case "Offline":
        return (
          <StatusFact dot={isActive ? "warn" : "off"} warn={isActive}>
            Offline
          </StatusFact>
        );
      case "AuthFailed":
        return (
          <StatusFact dot="warn" warn>
            Password incorrect
          </StatusFact>
        );
      case "IdentityChanged":
        return (
          <StatusFact dot="warn" warn>
            Identity changed
          </StatusFact>
        );
      case "SelfConnection":
        return (
          <StatusFact dot="warn" warn>
            This is the computer you're using
          </StatusFact>
        );
      default:
        return (
          <StatusFact warn={isActive}>{isRefreshing ? "Checking…" : "Status unknown"}</StatusFact>
        );
    }
  })();
  const showModel = (status === "Online" || status === undefined || status === "Unknown") && server.model;

  return (
    <div className={cn(isActive && "bg-sage-bg/45")}>
      <SourceRow
        tile={<ComputerTile />}
        name={
          <span className="flex items-center gap-2">
            <span className="truncate">{displayName}</span>
            {server.plaintext_allowed && !server.tls && (
              <Badge variant="outline" className="border-warn/30 bg-warn-bg text-warn">
                Unencrypted
              </Badge>
            )}
          </span>
        }
        facts={
          <SourceFacts>
            {statusFact}
            {showModel ? <RemoteModelFact model={showModel} /> : null}
            {addressShown ? <span className="shrink-0">{address}</span> : null}
            {isRefreshing ? <Spinner className="size-3" /> : null}
          </SourceFacts>
        }
        action={
          <>
            {fix ? (
              <SourceRowButton aria-label={fix.label} onClick={handleEdit}>
                {fix.text}
              </SourceRowButton>
            ) : null}
            {isActive ? (
              <span className="inline-flex items-center gap-1.5 text-xs font-medium text-sage">
                <CircleCheck aria-hidden="true" className="size-4 fill-sage text-sage-foreground" />
                In use
              </span>
            ) : !isSelf && !useInMenu ? (
              <SourceRowButton aria-label={`Use: ${label}`} onClick={() => onSelect(server.id)}>
                Use
              </SourceRowButton>
            ) : null}
          </>
        }
        menu={
          <DropdownMenu>
            <DropdownMenuTrigger
              render={
                <Button
                  variant="ghost"
                  size="icon-sm"
                  className="size-7"
                  aria-label={`${label} options`}
                  disabled={removing}
                />
              }
            >
              {removing ? <Spinner className="size-4" /> : <Ellipsis className="size-4" />}
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              {useInMenu ? (
                <DropdownMenuItem onClick={() => onSelect(server.id)}>Use</DropdownMenuItem>
              ) : null}
              {isActive && onDeselect ? (
                <DropdownMenuItem onClick={onDeselect}>Stop using</DropdownMenuItem>
              ) : null}
              <DropdownMenuItem onClick={handleEdit}>Edit</DropdownMenuItem>
              <DropdownMenuItem onClick={() => void handleRemove()}>Remove</DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        }
      />
      {isActive && status === "Online" ? (
        <RemoteTranscriptionModelControl
          key={server.id}
          server={server}
          serverName={displayName}
          onUpdated={onServerUpdated}
        />
      ) : null}
    </div>
  );
}
