import { useCallback } from "react";
import { ModelsSection } from "../sections/ModelsSection";
import { useSettings } from "@/contexts/SettingsContext";
import { useDownloadProgress, useModelManagementContext } from "@/contexts/ModelManagementContext";
import { createLogger } from "@/lib/logger";

import type { SourceFilterProps } from "../sections/models/types";

const log = createLogger("models-tab");

export function ModelsTab(sourceFilterProps: SourceFilterProps) {
  const { settings, updateSettings } = useSettings();

  // Use the model management context
  const downloadProgress = useDownloadProgress();
  const {
    downloadPhases,
    verifyingModels,
    downloadErrors,
    isLoading,
    downloadModel,
    cancelDownload,
    deleteModel,
    repairModel,
    loadModels,
    sortedModels,
  } = useModelManagementContext();

  // Handle deleting a model with settings update
  const handleDeleteModel = useCallback(
    async (modelName: string) => {
      // delete_model failures are surfaced to the user by the hook; swallow the
      // rethrow here so the model row's fire-and-forget onDelete(name) does not
      // become an unhandled rejection. Selection stays unchanged on failure.
      let deleted = false;
      try {
        deleted = await deleteModel(modelName);
      } catch (error) {
        log.error("Model deletion failed:", error);
        return;
      }

      // If deleted model was the current one, clear selection in settings
      if (deleted && settings?.current_model === modelName) {
        try {
          await updateSettings({ current_model: "", current_model_engine: "whisper" });
        } catch {
          // The error can name a shortcut; it is not logged.
          log.error("Failed to clear the removed model's selection");
        }
      }
    },
    [deleteModel, settings, updateSettings],
  );

  return (
    <ModelsSection
      {...sourceFilterProps}
      models={sortedModels}
      downloadProgress={downloadProgress}
      downloadPhases={downloadPhases}
      verifyingModels={verifyingModels}
      downloadErrors={downloadErrors}
      isLoading={isLoading}
      currentModel={settings?.current_model}
      onDownload={downloadModel}
      onDelete={handleDeleteModel}
      onCancelDownload={cancelDownload}
      onRepair={repairModel}
      onSelect={async (modelName) => {
        if (!settings) return;
        const selectedModel = sortedModels.find(([name]) => name === modelName)?.[1];
        // The spoken language stays the user's choice; the Models section says
        // when the new model cannot honour it (get_language_status).
        await updateSettings({
          current_model: modelName,
          current_model_engine: selectedModel?.engine ?? "whisper",
        });
      }}
      refreshModels={async () => {
        await loadModels();
      }}
    />
  );
}
