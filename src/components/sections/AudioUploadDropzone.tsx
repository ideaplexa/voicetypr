import { Button } from "@/components/settings/SettingsButton";
import { cn } from "@/lib/utils";
import { Upload } from "lucide-react";

export function AudioUploadDropzone({
  isDragging,
  isProcessing,
  onSelectFile,
}: {
  isDragging: boolean;
  isProcessing: boolean;
  onSelectFile: () => void;
}) {
  return (
    // The whole area takes a mouse click; the button inside is the keyboard's way in.
    <div
      data-testid="audio-dropzone"
      onClick={isProcessing ? undefined : onSelectFile}
      className={cn(
        "relative rounded-xl border-2 border-dashed p-10 text-center transition-colors",
        isDragging ? "border-sage bg-sage-bg/40" : "border-border/60 hover:border-border",
        !isProcessing && "cursor-pointer",
      )}
    >
      {isDragging ? (
        <div className="space-y-1">
          <Upload className="h-7 w-7 mx-auto text-sage animate-pulse" />
          <p className="text-sm font-medium text-sage">Drop your audio or video file here</p>
          <p className="text-xs text-muted-foreground">WAV, MP3, M4A, FLAC, OGG, MP4 or WebM</p>
        </div>
      ) : (
        <div className="space-y-3">
          <div className="space-y-1">
            <Upload className="h-7 w-7 mx-auto text-muted-foreground" />
            <p className="text-sm font-medium">Drop an audio or video file</p>
            <p className="text-xs text-muted-foreground">WAV, MP3, M4A, FLAC, OGG, MP4 or WebM</p>
          </div>
          <Button
            onClick={(event) => {
              event.stopPropagation();
              onSelectFile();
            }}
            variant="outline"
            className="mx-auto"
            disabled={isProcessing}
          >
            <Upload className="h-4 w-4 mr-2" />
            Choose file
          </Button>
        </div>
      )}
    </div>
  );
}
