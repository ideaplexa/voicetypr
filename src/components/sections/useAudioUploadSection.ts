import { useState, useEffect, useRef } from "react";
import { toast } from "sonner";
import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";
import { useSettings } from "@/contexts/SettingsContext";
import { useModelAvailabilityContext } from "@/contexts/ModelAvailabilityContext";
import { listen } from "@tauri-apps/api/event";
import { getModelDisplayName } from "@/lib/model-display";
import { isCloudEngine } from "@/lib/cloudProviders";
import { useUploadStore } from "@/state/upload";
import { createLogger } from "@/lib/logger";
import { readFilePeer, useFilePeer } from "./useFilePeer";

const log = createLogger("audio-upload");

export function useAudioUploadSection() {
  const [copied, setCopied] = useState(false);
  const copiedTimer = useRef<number | undefined>(undefined);
  useEffect(() => () => window.clearTimeout(copiedTimer.current), []);
  const [isDragging, setIsDragging] = useState(false);
  const activePeer = useFilePeer();
  const { settings } = useSettings();
  const { selectedModelAvailable, remoteAvailable, remoteSelected } = useModelAvailabilityContext();
  const {
    selectedFile,
    jobId,
    status,
    resultText,
    error: storeError,
    speakerSegments,
    diarizationError,
    diarized,
    select,
    clearSelection,
    start,
    cancel,
    cancelling,
    committing,
    pausedForDictation,
    reset,
  } = useUploadStore();

  const isProcessing = status === "processing";
  const effectiveFileName = selectedFile?.name || null;
  const hasEffectiveSelection = !!selectedFile;
  const isCurrentSelection = () => {
    const current = useUploadStore.getState();
    return current.selectedFile === selectedFile && current.jobId === jobId;
  };

  const resolveHistoryModelName = async (remoteServerIdOverride?: string | null) => {
    const effectiveRemoteId = remoteServerIdOverride ?? activePeer?.id;
    if (!effectiveRemoteId) {
      return isCloudEngine(settings?.current_model_engine ?? "whisper")
        ? getModelDisplayName(settings?.current_model) || ""
        : getModelDisplayName(settings?.current_model) || "";
    }

    try {
      const servers = await invoke<
        Array<{
          id: string;
          name?: string;
          host: string;
          port: number;
        }>
      >("list_remote_servers");
      if (!Array.isArray(servers)) {
        return `Remote: ${effectiveRemoteId}`;
      }

      const activeServer = servers.find((server) => server.id === effectiveRemoteId);

      if (!activeServer) {
        return `Remote: ${effectiveRemoteId}`;
      }

      const displayName = activeServer.name || `${activeServer.host}:${activeServer.port}`;
      return `Remote: ${displayName}`;
    } catch (error) {
      log.error("Failed to resolve active remote server name:", error);
      return `Remote: ${effectiveRemoteId}`;
    }
  };

  const activeSourceLabel = activePeer
    ? "Remote Voicetypr"
    : isCloudEngine(settings?.current_model_engine ?? "whisper")
      ? getModelDisplayName(settings?.current_model) || "No source selected"
      : getModelDisplayName(settings?.current_model) || "No source selected";

  const handleFileSelect = async () => {
    try {
      const selected = await open({
        multiple: false,
        filters: [
          {
            name: "Audio/Video Files",
            extensions: ["wav", "mp3", "m4a", "flac", "ogg", "mp4", "webm"],
          },
        ],
      });

      if (selected && typeof selected === "string") {
        select(selected);
      }
    } catch (error) {
      log.error("Failed to select file:", error);
      toast.error("Failed to select file");
    }
  };

  const handleTranscribe = async () => {
    if (!selectedFile) {
      toast.error("Please select an audio file first");
      return;
    }

    const [latestPeer, latestAvailability, needsChoice] = await Promise.all([
      readFilePeer(),
      invoke<{ remote_available?: boolean; remote_selected?: boolean } | null>("get_recognition_availability_snapshot").catch(
        () => null,
      ),
      invoke<boolean>("source_choice_required").catch(() => true),
    ]);
    if (!isCurrentSelection()) return;
    if (needsChoice) {
      toast.error("Couldn’t read network settings. Choose a model in Transcription before continuing.");
      return;
    }
    if (
      activePeer === undefined ||
      latestPeer === undefined ||
      activePeer?.id !== latestPeer?.id ||
      activePeer?.binding !== latestPeer?.binding ||
      ((remoteSelected || latestAvailability?.remote_selected) && !latestPeer)
    ) {
      toast.error("The transcription source changed. Check Transcription and try again.");
      return;
    }
    const effectiveRemoteSelected = !!latestPeer;
    const effectiveRemoteAvailable = latestAvailability?.remote_available ?? remoteAvailable;

    if (effectiveRemoteSelected && (!effectiveRemoteAvailable || !latestPeer.binding)) {
      toast.error("Selected remote unavailable. Reconnect or choose another source.");
      return;
    }

    if (!settings?.current_model && !effectiveRemoteAvailable) {
      toast.error("Select a speech model in Transcription before transcribing.");
      return;
    }

    if (!effectiveRemoteSelected && selectedModelAvailable === false) {
      const engine = settings?.current_model_engine || "whisper";
      toast.error(
        isCloudEngine(engine)
          ? "Connect your cloud provider before transcribing audio."
          : "Download the selected model before transcribing audio.",
      );
      return;
    }

    if (isProcessing) {
      toast.info("A transcription is already in progress");
      return;
    }

    const historyModelName = await resolveHistoryModelName(latestPeer?.id);
    if (!isCurrentSelection()) return;

    const result = await start(
      settings?.current_model || "",
      effectiveRemoteSelected ? null : settings?.current_model_engine || "whisper",
      historyModelName,
      latestPeer?.binding ?? undefined,
    );

    try {
      if (result?.outcome === "error") {
        toast.error(result.message);
      } else if (result?.outcome === "unsaved") {
        toast.warning("Couldn’t save to History", {
          description: "Copy or save the result in the Transcribe a file dialog.",
        });
      } else if (result?.outcome === "success") {
        toast.success("Transcription completed and saved to history!");
      }
    } catch (error) {
      log.error("[Upload] Transcription handling failed:", error);
      toast.error(`Transcription failed: ${error}`);
    } finally {
      // keep store state; UI renders from it
    }
  };

  const handleCopy = async () => {
    if (resultText) {
      try {
        await navigator.clipboard.writeText(resultText);
        if (!isCurrentSelection()) return;
        setCopied(true);
        toast.success("Copied to clipboard");
        window.clearTimeout(copiedTimer.current);
        copiedTimer.current = window.setTimeout(() => {
          if (isCurrentSelection()) setCopied(false);
        }, 2000);
      } catch (error) {
        if (!isCurrentSelection()) return;
        log.error("Failed to copy:", error);
        toast.error("Failed to copy to clipboard");
      }
    }
  };

  const handleSaveAs = async () => {
    if (!resultText) return;
    const base = (selectedFile?.name || "transcript").replace(/\.[^/.]+$/, "");
    try {
      const path = await save({
        defaultPath: `${base}.txt`,
        filters: [
          { name: "Text", extensions: ["txt"] },
          { name: "Markdown", extensions: ["md"] },
        ],
      });
      if (!path) return; // cancelled
      const content = path.toLowerCase().endsWith(".md")
        ? `# ${base}\n\n${resultText}`
        : resultText;
      await invoke("save_transcript_file", { path, content });
      toast.success("Transcript saved");
    } catch (e) {
      toast.error(`Save failed: ${e}`);
    }
  };

  const handleReset = () => {
    reset();
    setCopied(false);
  };

  useEffect(() => {
    const handleFileDrop = (filePath: string): boolean => {
      const current = useUploadStore.getState();
      if (current.status === "done" && current.error) {
        toast.info("Choose Transcribe Another File when you’re ready to replace this transcript.");
        return false;
      }

      const supportedExtensions = ["wav", "mp3", "m4a", "flac", "ogg", "mp4", "webm"];
      const fileExtension = filePath.split(".").pop()?.toLowerCase();

      if (!fileExtension || !supportedExtensions.includes(fileExtension)) {
        toast.error("Unsupported file format. Please drop an audio or video file.");
        return false;
      }

      select(filePath);
      setCopied(false);
      return true;
    };

    const unlisten = listen("tauri://drag-drop", (event) => {
      setIsDragging(false);
      if (useUploadStore.getState().status === "processing") return;

      const payload = event.payload as { paths: string[]; position: { x: number; y: number } };
      if (payload.paths && payload.paths.length > 0) {
        if (handleFileDrop(payload.paths[0]) && payload.paths.length > 1) {
          toast.info("One file at a time. Only the first file you dropped was added.");
        }
      }
    });

    const showDrag = () => {
      if (useUploadStore.getState().status !== "processing") setIsDragging(true);
    };
    const unlistenEnter = listen("tauri://drag-enter", showDrag);
    const unlistenOver = listen("tauri://drag-over", showDrag);

    const unlistenLeave = listen("tauri://drag-leave", () => {
      setIsDragging(false);
    });

    return () => {
      unlisten.then((fn) => fn());
      unlistenEnter.then((fn) => fn());
      unlistenOver.then((fn) => fn());
      unlistenLeave.then((fn) => fn());
    };
  }, [select]);

  return {
    copied,
    setCopied,
    isDragging: isDragging && !isProcessing,
    selectedFile,
    status,
    resultText,
    storeError,
    speakerSegments,
    diarizationError,
    diarized,
    clearSelection,
    isProcessing,
    effectiveFileName,
    hasEffectiveSelection,
    activeSourceLabel,
    handleFileSelect,
    handleTranscribe,
    handleCancel: () => void cancel(),
    isCancelling: cancelling,
    isPausedForDictation: isProcessing && pausedForDictation,
    canCancel: !committing,
    handleCopy,
    handleSaveAs,
    handleReset,
  };
}
