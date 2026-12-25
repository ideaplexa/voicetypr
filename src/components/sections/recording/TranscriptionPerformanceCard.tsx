import { Button } from "@/components/settings/SettingsButton";
import { SettingsCard, SettingRow } from "@/components/settings/settings-ui";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { useSettings } from "@/contexts/SettingsContext";
import { useOptionalModelManagementContext } from "@/contexts/ModelManagementContext";
import { createLogger } from "@/lib/logger";
import { isWindows } from "@/lib/platform";
import type { AccelerationStatus } from "@/types/acceleration";
import type { TranscriptionAcceleration } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";
import { toast } from "sonner";
import {
  getAccelerationGuidance,
  getAccelerationToastDescription,
  isAccelerationStatus,
} from "./acceleration";

const log = createLogger("recording-settings");

export function TranscriptionPerformanceCard() {
  const { settings, updateSettings } = useSettings();
  const modelManagement = useOptionalModelManagementContext();
  const gpuControlsAvailable =
    modelManagement?.models[settings?.current_model ?? ""]?.gpu_controls_available === true;
  const [accelerationStatus, setAccelerationStatus] = useState<AccelerationStatus | null>(null);
  const [testingAcceleration, setTestingAcceleration] = useState(false);
  const [pendingAcceleration, setPendingAcceleration] = useState<TranscriptionAcceleration | null>(null);

  const loadAccelerationStatus = useCallback(async () => {
    try {
      const status = await invoke<AccelerationStatus>("get_transcription_acceleration_status");
      if (isAccelerationStatus(status)) {
        setAccelerationStatus(status);
      }
    } catch (error) {
      log.error("Failed to check acceleration status:", error);
    }
  }, []);

  useEffect(() => {
    if (!isWindows || !gpuControlsAvailable) return;
    const timeoutId = window.setTimeout(() => {
      void loadAccelerationStatus();
    }, 0);
    return () => window.clearTimeout(timeoutId);
  }, [gpuControlsAvailable, loadAccelerationStatus]);

  if (!settings || !isWindows || !gpuControlsAvailable) return null;

  const handleAccelerationChange = async (value: TranscriptionAcceleration) => {
    setPendingAcceleration(value);
    try {
      await updateSettings({ transcription_acceleration: value }, { publishAfterSave: true });
      await loadAccelerationStatus();
      toast.success(
        value === "auto"
          ? "Acceleration set to Auto"
          : value === "gpu"
            ? "GPU acceleration preferred"
            : "CPU-only transcription enabled",
      );
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      toast.error("Failed to change acceleration", { description: message });
    } finally {
      setPendingAcceleration(null);
    }
  };

  const handleTestAcceleration = async () => {
    setTestingAcceleration(true);
    try {
      const status = await invoke<AccelerationStatus>("test_transcription_acceleration");
      if (isAccelerationStatus(status)) {
        setAccelerationStatus(status);
        if (status.gpu_available === true) {
          toast.success(status.message || "GPU acceleration is available");
        } else if (status.gpu_available === false) {
          toast.warning(status.message, {
            description: getAccelerationToastDescription(status),
          });
        } else {
          toast.info(status.message);
        }
      }
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      toast.error("GPU acceleration test failed", { description: message });
      await loadAccelerationStatus();
    } finally {
      setTestingAcceleration(false);
    }
  };

  const acceleration = pendingAcceleration ?? settings.transcription_acceleration ?? "auto";

  return (
    <SettingsCard title="Transcription performance">
      <SettingRow
        title="Acceleration"
        description={
          acceleration === "auto"
            ? "Use GPU when available, fall back to CPU (recommended)"
            : acceleration === "gpu"
              ? "Always use the GPU"
              : "Always use the CPU"
        }
        control={
          <Select
            items={[
              { value: "auto", label: "Auto" },
              { value: "gpu", label: "GPU" },
              { value: "cpu", label: "CPU" },
            ]}
            value={acceleration}
            disabled={pendingAcceleration !== null}
            onValueChange={(value) => {
              if (value != null) void handleAccelerationChange(value);
            }}
          >
            <SelectTrigger aria-label="Transcription acceleration" className="w-[140px]">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="auto">Auto</SelectItem>
              <SelectItem value="gpu">GPU</SelectItem>
              <SelectItem value="cpu">CPU</SelectItem>
            </SelectContent>
          </Select>
        }
      />

      <div className="flex items-start justify-between gap-4 rounded-lg bg-muted/40 p-3">
        <div className="space-y-1">
          <p className="text-sm font-medium">
            {accelerationStatus?.effective_backend === "vulkan"
              ? "GPU acceleration ready"
              : accelerationStatus?.effective_backend === "metal"
                ? "Using Metal acceleration"
                : accelerationStatus?.effective_backend === "cpu"
                  ? "Using CPU mode"
                  : "Acceleration status"}
          </p>
          <p className="text-xs text-muted-foreground">
            {accelerationStatus?.message ?? "Voicetypr will test GPU acceleration when needed."}
          </p>
          {accelerationStatus?.diagnostic_code !== "ready" && (
            <p className="text-xs text-muted-foreground">
              {getAccelerationGuidance(accelerationStatus)}
            </p>
          )}
          {accelerationStatus?.last_error && (
            <p className="text-xs text-warn">{accelerationStatus.last_error}</p>
          )}
        </div>
        <Button
          type="button"
          variant="outline"
          size="sm"
          onClick={handleTestAcceleration}
          disabled={testingAcceleration}
        >
          {testingAcceleration ? "Checking..." : isWindows ? "Test GPU" : "Check Status"}
        </Button>
      </div>
    </SettingsCard>
  );
}
