import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { createLogger } from "@/lib/logger";
import type { AISettings } from "@/types/ai";

const log = createLogger("on-device-providers");

/**
 * Which providers keep text on this computer, as the backend classifies them.
 * Re-read when `revision` changes; undefined until the first answer.
 */
export function useOnDeviceProviders(revision: string): string[] | undefined {
  const [providers, setProviders] = useState<string[]>();
  useEffect(() => {
    let active = true;
    void (async () => {
      try {
        const settings = await invoke<AISettings | undefined>("get_ai_settings");
        if (active) setProviders(settings?.onDeviceProviders ?? []);
      } catch {
        log.warn("Failed to read which providers are on this computer");
      }
    })();
    return () => {
      active = false;
    };
  }, [revision]);
  return providers;
}
