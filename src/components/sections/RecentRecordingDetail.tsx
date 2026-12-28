import { appDisplayName } from "@/lib/appDisplayName";
import { useEffect, useState, type MouseEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Copy, FolderOpen, Loader2, Pencil, RotateCcw, Sparkles, Trash2, Undo2, X } from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/settings/SettingsButton";
import { DictionarySuggestions } from "@/components/settings/DictionarySuggestions";
import { Textarea } from "@/components/ui/textarea";
import { useDictionarySuggestions, type DictionarySuggestion } from "@/state/dictionarySuggestions";
import { useHistoryDrafts } from "@/state/historyDrafts";
import { getErrorMessage } from "@/utils/error";
import { getModelDisplayName } from "@/lib/model-display";
import type { TranscriptionHistory } from "@/types";
import { migratePreset, presetDisplayLabel, presetRequiresAiFormatting } from "@/types/ai";
import { formatDurationMs, sourceLabel } from "./recentRecordingsHelpers";
import { parseHistoryDate } from "@/lib/history-date";
import { polishFallbackNotice } from "@/lib/polishFallback";

interface Props {
  item: TranscriptionHistory;
  verified: boolean;
  checked: boolean;
  reTranscribing: boolean;
  reTranscribingModel?: string;
  onReTranscribe: (item: TranscriptionHistory) => void;
  onShowInFolder: (item: TranscriptionHistory) => void;
  onDelete: (event: MouseEvent, id: string) => void;
  onEdited?: () => void;
  onClose: () => void;
}

function formatHistoryDateTime(timestamp: Date): string {
  const date = parseHistoryDate(timestamp);
  if (!date) return "Unknown date";
  const now = new Date();
  const today = new Date(now.getFullYear(), now.getMonth(), now.getDate());
  const day = new Date(date.getFullYear(), date.getMonth(), date.getDate());
  const dayOffset = Math.round((today.getTime() - day.getTime()) / 86_400_000);
  const label =
    dayOffset === 0
      ? "Today"
      : dayOffset === 1
        ? "Yesterday"
        : date.toLocaleDateString([], { month: "short", day: "numeric" });
  const time = date.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  return `${label} ${time}`;
}

export function RecentRecordingDetail({
  item,
  verified,
  checked,
  reTranscribing,
  reTranscribingModel,
  onReTranscribe,
  onShowInFolder,
  onDelete,
  onEdited,
  onClose,
}: Props) {
  const offer = useDictionarySuggestions((state) => state.offer);
  const draft = useHistoryDrafts((state) => state.drafts[item.id] ?? null);
  const setDraft = (text: string) => useHistoryDrafts.getState().setDraft(item.id, text);
  const dropDraft = () => useHistoryDrafts.getState().dropDraft(item.id);
  const [saving, setSaving] = useState(false);
  const [saved, setSaved] = useState<string | null>(null);
  const [offered, setOffered] = useState<string[]>([]);
  const text = saved ?? item.text;
  // The list must not move on to a newer dictation while an edit is unsaved.
  const saveEdit = async () => {
    if (draft === null) return;
    setSaving(true);
    try {
      const found = await invoke<DictionarySuggestion[] | null>("update_transcription_text", {
        id: item.id,
        text: draft,
      });
      offer(found ?? []);
      setOffered((found ?? []).map((suggestion) => suggestion.id));
      setSaved(draft.trim());
      dropDraft();
      onEdited?.();
    } catch (error) {
      toast.error(getErrorMessage(error, "Couldn't save your edit"));
    } finally {
      setSaving(false);
    }
  };
  const failed = item.status === "failed";
  const inProgress = item.status === "in_progress" || reTranscribing;
  const app = item.writing?.context_hint?.app_name;
  const name = app && app !== "Other" ? appDisplayName(app) : sourceLabel(item.writing?.source);
  const words = text.trim() ? text.trim().split(/\s+/).length : 0;
  const polishMode = item.writing?.ai_applied ? item.writing.mode : undefined;
  const polishPreset = polishMode ? migratePreset(polishMode) : null;
  const polishLabel =
    polishPreset && presetRequiresAiFormatting(polishPreset) ? presetDisplayLabel(polishPreset) : null;
  const original =
    item.writing?.original_text && item.writing.original_text !== text
      ? item.writing.original_text
      : null;
  const preEdit = item.writing?.pre_edit_text;
  const recovery = original
    ? { label: "Before polish", text: original, copyLabel: "Copy original transcript", Icon: Sparkles }
    : preEdit && preEdit !== text
      ? { label: "Before voice edits", text: preEdit, copyLabel: "Copy text before voice edits", Icon: Undo2 }
      : null;
  const cleared = !text && Boolean(preEdit);
  const polishFallback =
    !item.writing?.ai_applied && item.writing?.polish_fallback_reason
      ? polishFallbackNotice(item.writing.polish_fallback_reason, item.writing.ai_provider)
      : null;
  const dateTime = formatHistoryDateTime(item.timestamp);
  const duration = item.writing?.audio_duration_ms;
  const meta = [
    name,
    dateTime,
    `${words} word${words === 1 ? "" : "s"}`,
    duration != null
      ? duration < 60_000
        ? `${(duration / 1000).toFixed(1)}\u00a0s`
        : formatDurationMs(duration)
      : null,
  ]
    .filter(Boolean)
    .join(" · ");
  const copy = async (text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      toast.success("Copied to clipboard");
    } catch {
      toast.error("Couldn't copy that text. Try again.");
    }
  };
  return (
    <div className="h-full overflow-y-auto p-[22px]">
      <div className="flex flex-wrap items-start justify-between gap-2">
        {/* One line: when it doesn't fit beside the actions, they move below it. */}
        <p title={meta} className="max-w-full truncate pt-[9px] text-[12px] text-muted-foreground">{meta}</p>
        <div className="ml-auto flex shrink-0 items-center gap-[2px]">
          {!inProgress && !cleared && (
            <Button size="sm" className="mr-1" onClick={() => void copy(text)}>
              <Copy className="size-[15px]" />
              Copy
            </Button>
          )}
          {!inProgress && !failed && draft === null && (
            <button
              type="button"
              aria-label="Edit text"
              title="Edit text"
              onClick={() => setDraft(text)}
              className="grid size-[33px] place-items-center rounded-[10px] text-muted-foreground hover:bg-muted"
            >
              <Pencil className="size-[15px]" />
            </button>
          )}
          {verified && (
            <button
              type="button"
              aria-label="Show recording in folder"
              title="Show recording in folder"
              onClick={() => onShowInFolder(item)}
              className="grid size-[33px] place-items-center rounded-[10px] text-muted-foreground hover:bg-muted"
            >
              <FolderOpen className="size-[15px]" />
            </button>
          )}
          {verified && (
            <button
              type="button"
              aria-label="Transcribe again"
              title="Transcribe again"
              disabled={inProgress}
              onClick={() => void onReTranscribe(item)}
              className="grid size-[33px] place-items-center rounded-[10px] text-muted-foreground hover:bg-muted disabled:opacity-50"
            >
              {inProgress ? (
                <Loader2 className="size-[15px] animate-spin" />
              ) : (
                <RotateCcw className="size-[15px]" />
              )}
            </button>
          )}
          <button
            type="button"
            aria-label="Delete"
            title="Delete"
            onClick={(event) => onDelete(event, item.id)}
            className="grid size-[33px] place-items-center rounded-[10px] text-muted-foreground hover:bg-muted hover:text-destructive"
          >
            <Trash2 className="size-[15px]" />
          </button>
          <button
            type="button"
            aria-label="Close detail"
            title="Close detail"
            onClick={onClose}
            className="grid size-[33px] place-items-center rounded-[10px] text-muted-foreground hover:bg-muted @min-[688px]:hidden"
          >
            <X className="size-[15px]" />
          </button>
        </div>
      </div>
      {inProgress && (
        <p className="mt-3 text-sm text-muted-foreground">
          {item.status === "in_progress" && !reTranscribing
            ? `Re-transcription in progress with ${getModelDisplayName(item.model) ?? item.model}...`
            : `Re-transcribing with ${reTranscribingModel}...`}
        </p>
      )}
      {failed && (
        <p className="mt-3 text-sm text-muted-foreground">
          {verified
            ? "Couldn't transcribe this. The audio is saved, so you can try again."
            : checked
              ? "Couldn't transcribe this, and the audio is no longer saved."
              : "Couldn't transcribe this."}
        </p>
      )}
      {item.writing?.translation_failed && !failed && !inProgress && (
        <p className="mt-3 text-sm text-muted-foreground">
          {item.writing.target_language
            ? `Couldn't translate this to ${item.writing.target_language}. Saved in the original language.`
            : "Couldn't translate this. Saved in the original language."}
        </p>
      )}
      {polishFallback && !failed && !inProgress && (
        <p className="mt-3 text-sm text-muted-foreground">{polishFallback}</p>
      )}
      {draft === null && cleared ? (
        <p className="mt-[14px] text-[15px] italic text-muted-foreground">Cleared by voice edit</p>
      ) : draft === null ? (
        <p className="mt-[14px] whitespace-pre-wrap break-words text-[17px] font-medium leading-[26px] text-foreground">
          {text}
        </p>
      ) : (
        <div className="mt-[14px]">
          <Textarea
            aria-label="Dictation text"
            autoFocus
            className="min-h-32 bg-card text-[15px] leading-[23px]"
            value={draft}
            onChange={(event) => setDraft(event.target.value)}
          />
          <p className="mt-2 text-xs text-muted-foreground">
            Fix a word Voicetypr got wrong and it will be offered for your Dictionary.
          </p>
          <div className="mt-3 flex gap-2">
            <Button
              size="sm"
              disabled={saving || !draft.trim() || draft.trim() === text}
              onClick={() => void saveEdit()}
            >
              Save
            </Button>
            <Button size="sm" variant="outline" disabled={saving} onClick={() => dropDraft()}>
              Cancel
            </Button>
          </div>
        </div>
      )}
      {offered.length > 0 && (
        <div className="mt-[14px]">
          <DictionarySuggestions only={offered} />
        </div>
      )}
      {recovery && (
        <section aria-label={recovery.label} className="mt-[14px] rounded-[10px] bg-muted p-[14px]">
          <div className="flex items-center justify-between gap-2">
            <h2 className="inline-flex items-center gap-[6px] text-[10.5px] font-semibold uppercase tracking-[0.5px] text-muted-foreground">
              <recovery.Icon className="size-3" />
              {recovery.label}
            </h2>
            <button
              type="button"
              title={recovery.copyLabel}
              aria-label={recovery.copyLabel}
              onClick={() => void copy(recovery.text)}
              className="text-xs text-muted-foreground hover:text-sage"
            >
              Copy original
            </button>
          </div>
          <p className="mt-[6px] whitespace-pre-wrap break-words text-[13px] leading-[19px] text-muted-foreground">
            {recovery.text}
          </p>
        </section>
      )}
      <div className="mt-[14px] flex flex-wrap gap-2 text-[11.5px] text-muted-foreground">
        {item.model && (
          <span className="rounded-[7px] border border-border px-[9px] py-1">
            {getModelDisplayName(item.model) ?? item.model}
          </span>
        )}
        {polishLabel && (
          <span className="rounded-[7px] border border-border px-[9px] py-1">
            Polish: {polishLabel}
          </span>
        )}
        {item.writing?.ai_provider && (
          <span className="rounded-[7px] border border-border px-[9px] py-1">
            {item.writing.ai_model
              ? (getModelDisplayName(item.writing.ai_model) ?? item.writing.ai_model)
              : item.writing.ai_provider}
          </span>
        )}
        {item.writing?.diarized && (
          <span className="rounded-[7px] border border-border px-[9px] py-1">Speakers</span>
        )}
      </div>
    </div>
  );
}
