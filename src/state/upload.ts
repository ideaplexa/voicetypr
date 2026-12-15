import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type UploadStatus = "idle" | "processing" | "done" | "error" | "cancelled";
export type UploadResult =
  | { outcome: "success"; text: string }
  | { outcome: "unsaved"; text: string }
  | { outcome: "blank" }
  | { outcome: "cancelled" }
  | { outcome: "error"; message: string };

export type SelectedFile = { path: string; name: string };
export type SpeakerSegment = { speaker_id: string; start_ms: number; end_ms: number };
export type TranscriptionWord = {
  text: string;
  start_ms?: number;
  end_ms?: number;
  speaker_id?: string;
  confidence?: number;
};

type UploadTranscriptionResult = {
  text: string;
  words: TranscriptionWord[] | null;
  metadata?: Record<string, unknown> | null;
};

type UploadState = {
  selectedFile: SelectedFile | null;
  status: UploadStatus;
  /** Cancel was pressed; the backend stops the job at its next check. */
  cancelling: boolean;
  /** The running upload's id, for cancelling whichever of its stages runs. */
  jobId: string | null;
  /** Saving to History: past this point Cancel is no longer offered. */
  committing: boolean;
  /** The upload waits between windows while a dictation uses the engine. */
  pausedForDictation: boolean;
  resultText: string | null;
  error: string | null;
  speakerSegments: SpeakerSegment[];
  diarizationError: string | null;
  diarized: boolean;
  select: (path: string) => void;
  clearSelection: () => void;
  start: (
    modelName: string,
    modelEngine: string | null,
    historyModelName?: string,
    peerBinding?: string,
  ) => Promise<UploadResult | null>;
  cancel: () => Promise<void>;
  reset: () => void;
};

export const useUploadStore = create<UploadState>((set, get) => ({
  selectedFile: null,
  status: "idle",
  cancelling: false,
  jobId: null,
  committing: false,
  pausedForDictation: false,
  resultText: null,
  error: null,
  speakerSegments: [],
  diarizationError: null,
  diarized: false,

  select: (path: string) => {
    const { status, error } = get();
    if (status === "processing" || (status === "done" && error)) return;

    const name = path.split(/[\\/]/).pop() || "audio file";
    set({
      selectedFile: { path, name },
      status: "idle",
      resultText: null,
      error: null,
      speakerSegments: [],
      diarizationError: null,
      diarized: false,
    });
  },

  clearSelection: () => get().reset(),

  start: async (modelName, modelEngine, historyModelName, peerBinding) => {
    const { selectedFile, status } = get();
    if (!selectedFile) return null;
    if (status === "processing") return null;
    const cancelled = (): UploadResult | null => {
      if (!get().cancelling) return null;
      set({ status: "cancelled", cancelling: false });
      return { outcome: "cancelled" };
    };
    // Names this upload's stages so a Cancel between them still reaches the next.
    const jobId = crypto.randomUUID();
    set({
      jobId,
      status: "processing",
      cancelling: false,
      committing: false,
      pausedForDictation: false,
      error: null,
      resultText: null,
      speakerSegments: [],
      diarizationError: null,
      diarized: false,
    });
    try {
      const stopListening = await listen<{ paused: boolean }>(
        "file-transcription-paused",
        (event) => set({ pausedForDictation: event.payload.paused }),
      ).catch(() => null);
      const res = await invoke<UploadTranscriptionResult>("transcribe_audio_file", {
        filePath: selectedFile.path,
        modelName,
        modelEngine,
        ...(peerBinding ? { peerBinding } : {}),
        jobId,
      }).finally(() => {
        stopListening?.();
        set({ pausedForDictation: false });
      });
      const cancelledResult = cancelled();
      if (cancelledResult) return cancelledResult;
      if (!res.text || res.text.trim() === "" || res.text === "[BLANK_AUDIO]") {
        set({ status: "error", error: "No speech detected in the audio file" });
        return { outcome: "blank" };
      }

      let speakerSegments: SpeakerSegment[] = [];
      let diarizationError: string | null = null;
      const parakeetUsesSidecar = modelEngine === "parakeet" &&
        (await invoke<{ models: { name: string; runtime?: string | null }[] }>("get_model_status")
          .catch(() => ({ models: [] })))
          .models.some((model) => model.name === modelName && model.runtime === "coreml");
      if (parakeetUsesSidecar && !get().cancelling) {
        try {
          speakerSegments = await invoke<SpeakerSegment[]>("diarize_audio_file", {
            filePath: selectedFile.path,
            jobId,
          });
        } catch (error) {
          diarizationError = String(error);
        }
      }

      const cancelledBeforeSave = cancelled();
      if (cancelledBeforeSave) return cancelledBeforeSave;
      set({ committing: true });
      let historyError: string | null = null;
      try {
        await invoke("save_transcription", {
          text: res.text,
          model: historyModelName || modelName,
          metadata: res.metadata ?? undefined,
        });
      } catch {
        historyError =
          "Couldn’t save to History. Copy the text or save it to a file before continuing.";
      }
      set({
        status: "done",
        committing: false,
        error: historyError,
        resultText: res.text,
        speakerSegments,
        diarizationError,
        diarized: res.words != null,
      });
      return { outcome: historyError ? "unsaved" : "success", text: res.text };
    } catch (e: any) {
      const cancelledResult = cancelled();
      if (cancelledResult) return cancelledResult;
      const message = String(e?.message || e);
      set({ status: "error", committing: false, error: message });
      return { outcome: "error", message };
    }
  },

  cancel: async () => {
    if (get().status !== "processing" || get().cancelling || get().committing) return;
    // The result is discarded even if the job had not registered yet.
    set({ cancelling: true });
    await invoke<boolean>("cancel_file_transcription", { jobId: get().jobId }).catch(
      () => false,
    );
  },

  reset: () => {
    if (get().status === "processing") return;

    set({
      selectedFile: null,
      status: "idle",
      resultText: null,
      error: null,
      speakerSegments: [],
      diarizationError: null,
      diarized: false,
    });
  },
}));
