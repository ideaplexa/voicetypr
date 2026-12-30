import { getOnboardingPreview } from "@/components/onboarding/onboardingPreview";
import { lazy, Suspense, useCallback, useEffect, useRef, useState, type SetStateAction } from "react";
import { onContinueSetup } from "@/components/onboarding/setupSteps";
import { AppErrorBoundary } from "@/components/ErrorBoundary";
import { AppShell } from "@/components/AppShell";
import { resolveScreen, type ScreenId, type SettingsPane } from "@/components/navigation";
import { LoadingState } from "@/components/onboarding/OnboardingChrome";
import { PrivacyConsentDialog } from "@/components/PrivacyConsentDialog";
import { useReadiness } from "@/contexts/ReadinessContext";
import { useLicense } from "@/contexts/LicenseContext";
import { useSettings } from "@/contexts/SettingsContext";
import { useInAppRecordingHotkey } from "@/hooks/useInAppRecordingHotkey";
import { useDownloadProgress, useModelManagementContext } from "@/contexts/ModelManagementContext";
import { useModelAvailabilityContext } from "@/contexts/ModelAvailabilityContext";
import { useAppBootstrap } from "@/components/app/useAppBootstrap";
import { useAppEvents } from "@/components/app/useAppEvents";
import { clearLicenseReason } from "@/lib/license-reason";
import { reportFrontendError } from "@/lib/reportFrontendError";
import { useOnboardingRecovery } from "@/components/app/useOnboardingRecovery";

import type { SourceFilter } from "@/components/sections/models/types";

const OnboardingDesktop = lazy(() =>
  import("@/components/onboarding/OnboardingDesktop").then((m) => ({
    default: m.OnboardingDesktop,
  })),
);
const WhatsNewDialog = lazy(() =>
  import("@/components/WhatsNewDialog").then((m) => ({
    default: m.WhatsNewDialog,
  })),
);

const progressOf = (progress: Record<string, number>) => progress;
const NO_PROGRESS: Record<string, number> = {};
const noProgress = () => NO_PROGRESS;

export function AppContainer() {
  const [{ activeSection, sourceFilter, settingsPane }, setNavigation] = useState<{
    activeSection: ScreenId;
    sourceFilter?: SourceFilter;
    settingsPane?: SettingsPane;
  }>({ activeSection: "history" });
  const setActiveSection = useCallback((action: SetStateAction<ScreenId>) => {
    setNavigation((current) => {
      const next = typeof action === "function" ? action(current.activeSection) : action;
      const destination = resolveScreen(next);
      if (destination.screen === "settings") {
        return { ...current, settingsPane: destination.pane ?? "general" };
      }
      // Destinations apply to one Transcription visit; returning derives the latest source.
      return {
        activeSection: next,
        settingsPane: resolveScreen(next).pane ?? (next === "settings" ? "general" : undefined),
        sourceFilter:
          resolveScreen(next).screen === "transcription" ? current.sourceFilter : undefined,
      };
    });
  }, []);
  const setSourceFilter = useCallback((filter: SourceFilter) => {
    setNavigation((current) => ({ ...current, sourceFilter: filter }));
  }, []);
  const openSettingsPane = useCallback((pane: SettingsPane) => {
    setNavigation((current) => ({ ...current, settingsPane: pane }));
  }, []);
  const { settings, refreshSettings, isLoading: loadingSettings } = useSettings();
  const { checkAccessibilityPermission, checkMicrophonePermission } = useReadiness();
  const { status: licenseStatus, checkFailed, startTrial, activateLicense, checkStatus, openPurchasePage } = useLicense();
  // Why the app opened License is said there once; leaving the page or gaining access ends it.
  const hasAccess = licenseStatus?.status === "trial" || licenseStatus?.status === "licensed";
  useEffect(() => {
    if (settingsPane !== "license" || hasAccess) clearLicenseReason();
  }, [settingsPane, hasAccess]);
  const modelAvailability = useModelAvailabilityContext();

  // Use the model management context for onboarding
  const modelManagement = useModelManagementContext();

  // In-app fallback: toggle recording when the global hotkey is swallowed by a
  // focused WebView2 text field (e.g. Ctrl+Space in the bug-report box).
  useInAppRecordingHotkey();

  // Track explicit onboarding completion so recovery-driven onboarding doesn't trigger post-onboarding effects.
  const hasCompletedOnboardingRef = useRef(false);

  const { justUpdatedVersion, setJustUpdatedVersion } = useAppBootstrap(settings);
  const [updateDialogMounted, setUpdateDialogMounted] = useState(false);
  if (justUpdatedVersion && !updateDialogMounted) {
    setUpdateDialogMounted(true);
  }

  // Finishing onboarding while the engine still downloads opens the app; the
  // download carries on and History shows what is still needed.
  const [finishedOnboarding, setFinishedOnboarding] = useState(false);
  const [openedWithoutFinishing, setOpenedWithoutFinishing] = useState<"loader" | "setup" | null>(null);
  if (openedWithoutFinishing && settings?.onboarding_completed === true) {
    setOpenedWithoutFinishing(null);
  }
  useEffect(() => onContinueSetup(() => setOpenedWithoutFinishing(null)), []);
  // Finished setup and a ready engine are separate: once setup is finished or
  // left for later, a missing model never forces it back; History says what's missing.
  const showOnboarding = Boolean(
    (settings?.onboarding_completed === false && !openedWithoutFinishing) ||
    (modelAvailability.hasModels === false && !finishedOnboarding && settings?.onboarding_completed !== true),
  );
  useAppEvents({
    openSettingsPane,
    setActiveSection,
    setSourceFilter,
    setupOpen: showOnboarding,
    pillShown: settings?.pill_indicator_mode !== "never",
    hasAccess: licenseStatus?.status === "trial" || licenseStatus?.status === "licensed",
  });

  // Progress is only needed by onboarding; subscribing elsewhere would re-render
  // this container on every tick.
  const downloadProgress = useDownloadProgress(showOnboarding ? progressOf : noProgress);

  useOnboardingRecovery({
    showOnboarding,
    hasCompletedOnboardingRef,
    checkAccessibilityPermission,
    checkMicrophonePermission,
  });

  // The destination is set before completion is published, so History never shows first.
  const markOnboardingCompletionStarted = (open?: ScreenId) => {
    hasCompletedOnboardingRef.current = true;
    setActiveSection(open ?? "history");
  };

  const clearOnboardingCompletionMarker = () => {
    hasCompletedOnboardingRef.current = false;
  };

  const openAnyway = (from: "loader" | "setup") => {
    setOpenedWithoutFinishing(from);
    setFinishedOnboarding(true);
  };

  if (loadingSettings && !settings && !openedWithoutFinishing) {
    return <LoadingState label="Loading…" onOpenAnyway={() => openAnyway("loader")} />;
  }

  // Onboarding View
  if (showOnboarding) {
    return (
      <AppErrorBoundary onError={reportFrontendError}>
        <Suspense fallback={null}>
          <OnboardingDesktop
            previewStep={getOnboardingPreview()}
            onCompletionStart={markOnboardingCompletionStarted}
            onCompletionError={clearOnboardingCompletionMarker}
            onComplete={() => {
              setFinishedOnboarding(true);
              refreshSettings();
              void modelAvailability.checkModels();
            }}
            onOpenAnyway={() => openAnyway("setup")}
            licenseStatus={licenseStatus}
            licenseCheckFailed={checkFailed}
            onStartTrial={(name, email) => startTrial(name, email, { quiet: true })}
            onActivateLicense={(key) => activateLicense(key, { quiet: true })}
            onRecheckLicense={checkStatus}
            onOpenPricing={openPurchasePage}
            modelManagement={{ ...modelManagement, downloadProgress }}
          />
        </Suspense>
      </AppErrorBoundary>
    );
  }

  // Main App Layout
  return (
    <>
      <AppShell
        activeSection={activeSection}
        onSectionChange={setActiveSection}
        settingsPane={settingsPane}
        onSettingsPaneChange={openSettingsPane}
        onSettingsClose={() =>
          setNavigation((current) => ({ ...current, settingsPane: undefined }))
        }
        sourceFilter={sourceFilter}
        onSourceFilterChange={setSourceFilter}
      />
      {(settings?.onboarding_completed === true || openedWithoutFinishing === "setup") && <PrivacyConsentDialog />}
      {updateDialogMounted && (
        <Suspense fallback={null}>
          <WhatsNewDialog
            justUpdated
            version={justUpdatedVersion}
            actions={{
              onOpenTranscription: () => setActiveSection("transcription"),
              onOpenCommandLine: () => setActiveSection("agent"),
              onOpenCapabilities: () => setActiveSection("capabilities"),
            }}
            onClose={() => setJustUpdatedVersion(null)}
          />
        </Suspense>
      )}
    </>
  );
}
