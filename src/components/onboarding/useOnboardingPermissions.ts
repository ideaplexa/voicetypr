import type { PermissionState, Step } from "@/components/onboarding/onboardingTypes";
import { useAccessibilityPermission } from "@/hooks/useAccessibilityPermission";
import { useMicrophonePermission } from "@/hooks/useMicrophonePermission";
import { createLogger } from "@/lib/logger";
import { isWindows } from "@/lib/platform";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";

const log = createLogger("onboarding");

export function useOnboardingPermissions(currentStep: Step) {
  const windowsMic = isWindows && currentStep === "permissions";
  const [checkedWindowsMic, setCheckedWindowsMic] = useState(false);
  const {
    permissionStatus: microphonePermissionStatus,
    isChecking: checkingMicrophone,
    checkPermission: checkMicPermission,
    requestPermission: requestMicPermission,
  } = useMicrophonePermission({ checkOnMount: false, verifyGrantEvents: windowsMic });
  const {
    hasPermission: hasAccessPermission,
    checkPermission: checkAccessPermission,
    requestPermission: requestAccessPermission,
  } = useAccessibilityPermission({ checkOnMount: false });
  const [isRequestingPermission, setIsRequestingPermission] = useState<string | null>(null);
  const [accessibilityRequested, setAccessibilityRequested] = useState(false);

  const checkPermissions = useCallback(async () => {
    await Promise.all([checkMicPermission(), checkAccessPermission()]);
  }, [checkMicPermission, checkAccessPermission]);
  const checkPermissionsRef = useRef(checkPermissions);
  useEffect(() => {
    checkPermissionsRef.current = checkPermissions;
  });

  useEffect(() => {
    if (
      currentStep !== "try" &&
      currentStep !== "permissions" &&
      currentStep !== "shortcut" &&
      currentStep !== "done"
    )
      return;
    let cancelled = false;
    const check = async () => {
      await checkPermissionsRef.current();
      if (windowsMic && !cancelled) setCheckedWindowsMic(true);
    };
    void check();
    if (currentStep !== "try" && currentStep !== "permissions") return;
    window.addEventListener("focus", check);
    return () => {
      cancelled = true;
      if (windowsMic) setCheckedWindowsMic(false);
      window.removeEventListener("focus", check);
    };
  }, [currentStep, windowsMic]);

  const requestPermission = async (type: "microphone" | "accessibility") => {
    setIsRequestingPermission(type);
    try {
      if (type === "microphone") {
        if (microphonePermissionStatus === "not_determined") await requestMicPermission();
        else await invoke("open_microphone_settings");
      } else {
        if (!accessibilityRequested) {
          setAccessibilityRequested(true);
          await requestAccessPermission();
        } else await invoke("open_accessibility_settings");
      }
    } catch (error) {
      log.error(`Failed to request ${type} permission:`, error);
    } finally {
      setIsRequestingPermission(null);
    }
  };

  // Asks on first use; afterwards only System Settings can change the answer.
  const ensureMicrophone = async () => {
    if (microphonePermissionStatus === "not_determined") return requestMicPermission();
    await requestPermission("microphone");
    return false;
  };

  return {
    permissions: {
      microphone: {
        status:
          windowsMic && (!checkedWindowsMic || checkingMicrophone)
            ? "checking"
            : microphonePermissionStatus,
      } as PermissionState,
      accessibility: {
        status:
          hasAccessPermission === null
            ? "checking"
            : hasAccessPermission
              ? "granted"
              : accessibilityRequested
                ? "denied"
                : "not_determined",
      } as PermissionState,
    },
    isRequestingPermission,
    requestPermission,
    ensureMicrophone,
  };
}
