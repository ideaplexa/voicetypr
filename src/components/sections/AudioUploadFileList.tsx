import { Button } from "@/components/settings/SettingsButton";
import { FileAudio, FileText, Loader2 } from "lucide-react";

export function AudioUploadFileList({
  fileName,
  isProcessing,
  canChange,
  onChangeFile,
  onTranscribe,
  isCancelling,
  isPausedForDictation,
  canCancel,
  onCancel,
}: {
  fileName: string | null;
  isProcessing: boolean;
  canChange: boolean;
  onChangeFile: () => void;
  onTranscribe: () => void;
  isCancelling: boolean;
  isPausedForDictation: boolean;
  canCancel: boolean;
  onCancel: () => void;
}) {
  return (
    <>
      <div className="flex items-center justify-between p-3 rounded-lg bg-accent/50">
        <div className="flex items-center gap-3">
          <FileAudio className="h-4 w-4 text-muted-foreground" />
          <span className="text-sm font-medium">{fileName}</span>
        </div>
        {!isProcessing && canChange && (
          <Button size="sm" variant="ghost" onClick={onChangeFile}>
            Change
          </Button>
        )}
      </div>
      <div className="flex gap-2">
        <Button onClick={onTranscribe} className="flex-1" disabled={isProcessing}>
          {isProcessing ? (
            <>
              <Loader2 className="h-4 w-4 mr-2 animate-spin" />
              {isCancelling
                ? "Cancelling..."
                : isPausedForDictation
                  ? "Paused for your dictation..."
                  : "Processing..."}
            </>
          ) : (
            <>
              <FileText className="h-4 w-4 mr-2" />
              Transcribe
            </>
          )}
        </Button>
        {isProcessing && canCancel && (
          <Button variant="outline" onClick={onCancel} disabled={isCancelling}>
            Cancel
          </Button>
        )}
      </div>
    </>
  );
}
