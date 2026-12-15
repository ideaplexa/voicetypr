import { useEffect, type RefObject } from "react";
import { updateService } from "@/services/updateService";
import { createLogger } from "@/lib/logger";

const log = createLogger("app");

interface UseOnboardingRecoveryOptions {
  showOnboarding: boolean;
  hasCompletedOnboardingRef: RefObject<boolean>;
  checkAccessibilityPermission: () => Promise<unknown>;
  checkMicrophonePermission: () => Promise<unknown>;
}

export function useOnboardingRecovery({
  showOnboarding,
  hasCompletedOnboardingRef,
  checkAccessibilityPermission,
  checkMicrophonePermission,
}: UseOnboardingRecoveryOptions) {
  // Check permissions only after an explicit onboarding completion.
  useEffect(() => {
    if (!showOnboarding && hasCompletedOnboardingRef.current) {
      hasCompletedOnboardingRef.current = false;

      Promise.all([checkAccessibilityPermission(), checkMicrophonePermission()]).then(() => {
        log.info("Permissions refreshed after onboarding completion");
      });

      updateService.requestNotificationPermission();
    }
  }, [
    showOnboarding,
    hasCompletedOnboardingRef,
    checkAccessibilityPermission,
    checkMicrophonePermission,
  ]);
}
