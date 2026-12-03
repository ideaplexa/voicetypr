import { useCallback, useEffect, useRef, useState, type SetStateAction } from "react";
import { AppErrorBoundary } from "./ErrorBoundary";
import { AppShell } from "./AppShell";
import type { ScreenId } from "./navigation";
import { OnboardingDesktop } from "./onboarding/OnboardingDesktop";
import { ONBOARDING_RESET_EVENT } from "./onboarding/onboardingTypes";
import { UpdateAnnouncementDialog } from "./UpdateAnnouncementDialog";
import { PrivacyConsentDialog } from "./PrivacyConsentDialog";
import { useReadiness } from "@/contexts/ReadinessContext";
import { useSettings } from "@/contexts/SettingsContext";
import { useInAppRecordingHotkey } from "@/hooks/useInAppRecordingHotkey";
import { isWindows } from "@/lib/platform";
import { useModelManagementContext } from "@/contexts/ModelManagementContext";
import { useModelAvailabilityContext } from "@/contexts/ModelAvailabilityContext";
import { useAppBootstrap } from "./app/useAppBootstrap";
import { useAppEvents } from "./app/useAppEvents";
import { useOnboardingRecovery } from "./app/useOnboardingRecovery";

import type { SourceFilter } from "./sections/models/types";

export function AppContainer() {
  const [{ activeSection, sourceFilter }, setNavigation] = useState<{
    activeSection: ScreenId;
    sourceFilter?: SourceFilter;
  }>({ activeSection: "overview" });
  const setActiveSection = useCallback((action: SetStateAction<ScreenId>) => {
    setNavigation((current) => {
      const next = typeof action === "function" ? action(current.activeSection) : action;
      // Destinations apply to one Sources visit; returning derives the latest source.
      return {
        activeSection: next,
        sourceFilter: next === "models" ? current.sourceFilter : undefined,
      };
    });
  }, []);
  const setSourceFilter = useCallback((filter: SourceFilter) => {
    setNavigation((current) => ({ ...current, sourceFilter: filter }));
  }, []);
  const [forceShowOnboarding, setForceShowOnboarding] = useState(false);
  const { settings, refreshSettings } = useSettings();
  // Set when the user left setup for the app without finishing it; it lasts
  // until setup is finished, setup is reset, or the app restarts.
  const [openedWithoutFinishing, setOpenedWithoutFinishing] = useState(false);
  useEffect(() => {
    const reopenSetup = () => setOpenedWithoutFinishing(false);
    window.addEventListener(ONBOARDING_RESET_EVENT, reopenSetup);
    return () => window.removeEventListener(ONBOARDING_RESET_EVENT, reopenSetup);
  }, []);
  const { checkAccessibilityPermission, checkMicrophonePermission } = useReadiness();
  const modelAvailability = useModelAvailabilityContext();

  // Use the model management context for onboarding
  const modelManagement = useModelManagementContext();

  // Track explicit onboarding completion so recovery-driven onboarding doesn't trigger post-onboarding effects.
  const hasCompletedOnboardingRef = useRef(false);
  const forceOnboardingNeedsFreshAvailabilityRef = useRef(false);

  const { justUpdatedVersion, setJustUpdatedVersion } = useAppBootstrap(settings);

  useAppEvents({
    checkModels: modelAvailability.checkModels,
    setActiveSection,
    setSourceFilter,
    setForceShowOnboarding,
    forceOnboardingNeedsFreshAvailabilityRef,
  });

  const showOnboarding = Boolean(
    (settings?.onboarding_completed === false && !openedWithoutFinishing) ||
    forceShowOnboarding ||
    (modelAvailability.hasModels === false && !openedWithoutFinishing),
  );

  // In-app fallback: toggle recording when the global hotkey is swallowed by a
  // focused WebView2 text field (e.g. Ctrl+Space in the bug-report box). Off in
  // setup, where nothing records. Off on Windows, where the trigger engine's hook
  // now hears keys in our own windows and the fallback would toggle a second time.
  useInAppRecordingHotkey(!showOnboarding && !isWindows);

  useOnboardingRecovery({
    forceShowOnboarding,
    setForceShowOnboarding,
    hasModels: modelAvailability.hasModels,
    forceOnboardingNeedsFreshAvailabilityRef,
    showOnboarding,
    hasCompletedOnboardingRef,
    checkAccessibilityPermission,
    checkMicrophonePermission,
  });

  const markOnboardingCompletionStarted = () => {
    hasCompletedOnboardingRef.current = true;
  };

  const clearOnboardingCompletionMarker = () => {
    hasCompletedOnboardingRef.current = false;
  };

  // Onboarding View
  if (showOnboarding) {
    return (
      <AppErrorBoundary>
        <OnboardingDesktop
          onCompletionStart={markOnboardingCompletionStarted}
          onCompletionError={clearOnboardingCompletionMarker}
          onComplete={() => {
            setOpenedWithoutFinishing(false);
            setForceShowOnboarding(false);
            refreshSettings();
            void modelAvailability.checkModels();
          }}
          onOpenAnyway={() => {
            setOpenedWithoutFinishing(true);
            setForceShowOnboarding(false);
            // With no model ready, land where the user picks one.
            if (modelAvailability.hasModels === false) setActiveSection("models");
          }}
          onShowLicense={() => setActiveSection("license")}
          modelManagement={modelManagement}
        />
      </AppErrorBoundary>
    );
  }

  // Main App Layout
  return (
    <>
      <AppShell
        activeSection={activeSection}
        onSectionChange={setActiveSection}
        sourceFilter={sourceFilter}
        onSourceFilterChange={setSourceFilter}
      />
      <PrivacyConsentDialog />
      <UpdateAnnouncementDialog
        version={justUpdatedVersion}
        onClose={() => setJustUpdatedVersion(null)}
      />
    </>
  );
}
