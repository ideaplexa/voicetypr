import { useState, useEffect, useCallback } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { createLogger } from "@/lib/logger";

const log = createLogger("permissions");

interface AccessibilityPermissionOptions {
  // When false, skip the automatic check on mount and rely on explicit calls.
  checkOnMount?: boolean;
}

export function useAccessibilityPermission(options?: AccessibilityPermissionOptions) {
  const { checkOnMount = true } = options || {};
  const [hasPermission, setHasPermission] = useState<boolean | null>(null);
  const [isChecking, setIsChecking] = useState(false);

  const checkPermission = useCallback(async () => {
    setIsChecking(true);
    try {
      const result = await invoke<boolean>("check_accessibility_permission");
      setHasPermission(result);
      return result;
    } catch (error) {
      log.error("Failed to check accessibility permission:", error);
      setHasPermission(false);
      return false;
    } finally {
      setIsChecking(false);
    }
  }, []);

  const requestPermission = useCallback(async () => {
    try {
      const result = await invoke<boolean>("request_accessibility_permission");
      setHasPermission(result);
      return result;
    } catch (error) {
      log.error("Failed to request accessibility permission:", error);
      return false;
    }
  }, []);

  const checkPermissionSilently = useCallback(async () => {
    try {
      const result = await invoke<boolean>("check_accessibility_permission");
      setHasPermission(result);
    } catch {
      // Silently ignore errors during background polling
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

  // Poll for permission changes when permission is not granted and window is visible.
  // Pauses completely while hidden and re-checks immediately on focus / visibility return.
  useEffect(() => {
    if (!checkOnMount) return;
    if (hasPermission === true) return; // Stop polling once granted

    let interval: ReturnType<typeof setInterval> | undefined;

    const stopPolling = () => {
      if (interval !== undefined) {
        clearInterval(interval);
        interval = undefined;
      }
    };

    const startPolling = () => {
      if (document.hidden || interval !== undefined) return;
      interval = setInterval(() => {
        if (document.hidden) {
          stopPolling();
          return;
        }
        void checkPermissionSilently();
      }, 3000);
    };

    const handleVisibilityOrFocus = () => {
      if (document.hidden) {
        stopPolling();
      } else {
        void checkPermissionSilently();
        startPolling();
      }
    };

    startPolling();
    document.addEventListener("visibilitychange", handleVisibilityOrFocus);
    window.addEventListener("focus", handleVisibilityOrFocus);

    return () => {
      stopPolling();
      document.removeEventListener("visibilitychange", handleVisibilityOrFocus);
      window.removeEventListener("focus", handleVisibilityOrFocus);
    };
  }, [checkOnMount, hasPermission, checkPermissionSilently]);

  // Listen for permission changes
  useEffect(() => {
    let disposed = false;
    let unsubs: Array<() => void> = [];

    void Promise.allSettled([
      listen("accessibility-granted", () => {
        if (disposed) return;
        log.info("[useAccessibilityPermission] Permission granted event received");
        setHasPermission(true);
      }),
      listen("accessibility-denied", () => {
        if (disposed) return;
        log.info("[useAccessibilityPermission] Permission denied event received");
        setHasPermission(false);
      }),
    ]).then((results) => {
      const resolved = results.flatMap((result) =>
        result.status === "fulfilled" ? [result.value] : [],
      );
      if (disposed) {
        resolved.forEach((unsub) => unsub());
      } else {
        unsubs = resolved;
      }
    });

    return () => {
      disposed = true;
      unsubs.forEach((unsub) => unsub());
      unsubs = [];
    };
  }, []);

  return {
    hasPermission,
    isChecking,
    checkPermission,
    requestPermission,
  };
}
