import { useState, useEffect, useCallback, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { createLogger } from "@/lib/logger";

const log = createLogger("permissions");

interface MicrophonePermissionOptions {
  // When false, skip the automatic check on mount and rely on explicit calls.
  checkOnMount?: boolean;
  verifyGrantEvents?: boolean;
}

export function useMicrophonePermission(options?: MicrophonePermissionOptions) {
  const { checkOnMount = true, verifyGrantEvents = false } = options || {};
  const [hasPermission, setHasPermission] = useState<boolean | null>(null);
  const [isChecking, setIsChecking] = useState(false);
  const [permissionStatus, setPermissionStatus] = useState<"checking" | "granted" | "not_determined" | "denied" | "restricted">("checking");
  const latestCheck = useRef(0);

  const checkPermission = useCallback(async () => {
    const check = ++latestCheck.current;
    setIsChecking(true);
    try {
      const status = await invoke<"granted" | "not_determined" | "denied" | "restricted">("get_microphone_permission_status");
      if (check !== latestCheck.current) return false;
      const result = status === "granted";
      setPermissionStatus(status);
      setHasPermission(result);
      return result;
    } catch (error) {
      if (check !== latestCheck.current) return false;
      log.error("Failed to check microphone permission:", error);
      setHasPermission(false);
      setPermissionStatus("denied");
      return false;
    } finally {
      if (check === latestCheck.current) setIsChecking(false);
    }
  }, []);

  const requestPermission = useCallback(async () => {
    const request = ++latestCheck.current;
    setIsChecking(false);
    try {
      const result = await invoke<boolean>("request_microphone_permission");
      if (request !== latestCheck.current) return false;
      setHasPermission(result);
      setPermissionStatus(result ? "granted" : "denied");
      return result;
    } catch (error) {
      log.error("Failed to request microphone permission:", error);
      return false;
    }
  }, []);

  // Optionally check permission on mount
  useEffect(() => {
    if (!checkOnMount) return;
    void (async () => {
      await Promise.resolve();
      await checkPermission();
    })();
  }, [checkPermission, checkOnMount]);

  // Listen for permission changes
  useEffect(() => {
    const unlistenGranted = listen("microphone-granted", () => {
      if (verifyGrantEvents) {
        void checkPermission();
        return;
      }
      log.info("[useMicrophonePermission] Permission granted event received");
      setHasPermission(true);
      setPermissionStatus("granted");
    });

    const unlistenDenied = listen("microphone-denied", () => {
      log.info("[useMicrophonePermission] Permission denied event received");
      ++latestCheck.current;
      setIsChecking(false);
      setHasPermission(false);
      setPermissionStatus("denied");
    });

    return () => {
      Promise.all([unlistenGranted, unlistenDenied]).then((unsubs) => {
        unsubs.forEach((unsub) => unsub());
      });
    };
  }, [checkPermission, verifyGrantEvents]);

  return {
    hasPermission,
    permissionStatus,
    isChecking,
    checkPermission,
    requestPermission,
  };
}
