import { Badge } from "@/components/ui/badge";
import { cn } from "@/lib/utils";
import { AudioUploadDropzone } from "./AudioUploadDropzone";
import { AudioUploadFileList } from "./AudioUploadFileList";
import { AudioUploadResultPanels } from "./AudioUploadResultPanels";
import { useAudioUploadSection } from "./useAudioUploadSection";

export function AudioUploadSection() {
  const {
    copied,
    setCopied,
    isDragging,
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
    handleCancel,
    isCancelling,
    isPausedForDictation,
    canCancel,
    handleCopy,
    handleSaveAs,
    handleReset,
  } = useAudioUploadSection();

  return (
    <div className="flex flex-col gap-5">
      <div className="flex flex-wrap items-center justify-end gap-2">
        <Badge variant="secondary" className="max-w-[280px] truncate">
          Source: {activeSourceLabel}
        </Badge>
      </div>

        <div
          className={cn(
            "overflow-hidden rounded-xl border-2 transition-colors",
            isDragging ? "border-sage bg-sage-bg/40" : "border-transparent",
          )}
        >
          <div className="space-y-4">
            {status !== "done" && (
              <div className="space-y-4">
                {hasEffectiveSelection ? (
                  <AudioUploadFileList
                    fileName={effectiveFileName}
                    isProcessing={isProcessing}
                    canChange={!!selectedFile}
                    onChangeFile={() => {
                      clearSelection();
                      setCopied(false);
                    }}
                    onTranscribe={() => {
                      void handleTranscribe();
                    }}
                    isCancelling={isCancelling}
                    isPausedForDictation={isPausedForDictation}
                    canCancel={canCancel}
                    onCancel={handleCancel}
                  />
                ) : (
                  <AudioUploadDropzone
                    isDragging={isDragging}
                    isProcessing={isProcessing}
                    onSelectFile={() => {
                      void handleFileSelect();
                    }}
                  />
                )}
              </div>
            )}
          </div>
        </div>

      <AudioUploadResultPanels
        status={status}
        resultText={resultText}
        selectedFile={selectedFile}
        speakerSegments={speakerSegments}
        diarized={diarized}
        diarizationError={diarizationError}
        storeError={storeError}
        copied={copied}
        onCopy={() => {
          void handleCopy();
        }}
        onSaveAs={() => {
          void handleSaveAs();
        }}
        onReset={handleReset}
      />
    </div>
  );
}
