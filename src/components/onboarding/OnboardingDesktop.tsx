import { useEffect } from "react";
import { HotkeyStep } from "@/components/onboarding/HotkeyStep";
import { StepDots } from "@/components/onboarding/OnboardingChrome";
import { PermissionsStep } from "@/components/onboarding/PermissionsStep";
import { ReadinessStep } from "@/components/onboarding/ReadinessStep";
import { SourceStep } from "@/components/onboarding/SourceStep";
import { SuccessStep } from "@/components/onboarding/SuccessStep";
import { WelcomeStep } from "@/components/onboarding/WelcomeStep";
import {
  blockedLicenseStatus,
  focusLicenseKeyOnOpen,
} from "@/components/sections/LicenseRequiredNotice";
import { ReportProblemSection } from "@/components/sections/ReportProblemSection";
import { useLicense } from "@/contexts/LicenseContext";
import { Dialog, DialogContent, DialogTitle } from "@/components/ui/dialog";
import { sourceLabel, type OnboardingDesktopProps } from "@/components/onboarding/onboardingTypes";
import { useOnboardingDesktop } from "@/components/onboarding/useOnboardingDesktop";

export const OnboardingDesktop = function OnboardingDesktop(props: OnboardingDesktopProps) {
  const {
    currentStep,
    currentIndex,
    steps,
    sourceType,
    confirmSource,
    handleBack,
    handleNext,
    nextDisabled,
    permissions,
    checkingPermissions,
    isRequestingPermission,
    checkSinglePermission,
    requestPermission,
    local,
    cloud,
    remote,
    hotkey,
    holdToTalk,
    capturedBareModifier,
    hotkeyCheck,
    usesDefaultHotkey,
    onHotkeyChange,
    onEditingChange,
    onBareModifier,
    onHoldToTalkChange,
    stepError,
    isSavingHotkey,
    onContinueWithDefaultHotkey,
    isReportOpen,
    onReportOpenChange,
    telemetryOptIn,
    analyticsOptIn,
    isSavingCompletion,
    onTelemetryChange,
    onAnalyticsChange,
    completeOnboarding,
    onOpenAnyway,
  } = useOnboardingDesktop(props);
  const { status: licenseStatus, checkStatus, openPurchasePage } = useLicense();
  const licenseBlocked = blockedLicenseStatus(licenseStatus);
  const onSuccessStep = currentStep === "success";

  useEffect(() => {
    if (onSuccessStep) void checkStatus();
  }, [onSuccessStep, checkStatus]);

  return (
    <div className="min-h-screen overflow-hidden bg-[radial-gradient(110%_80%_at_50%_-10%,var(--sage-bg),transparent_55%),linear-gradient(180deg,var(--background),var(--background))] text-foreground">
      {currentStep !== "success" && (
        <div className="mx-auto flex w-full max-w-5xl items-center justify-between gap-4 px-8 py-6">
          <div>
            <p className="text-sm font-semibold tracking-tight">Voicetypr Setup</p>
            <p className="text-xs text-muted-foreground">{sourceLabel(sourceType)}</p>
          </div>
          <StepDots currentIndex={currentIndex} total={steps.length} />
        </div>
      )}

      <main className="mx-auto flex min-h-[calc(100vh-76px)] w-full max-w-5xl items-center justify-center px-8 pb-10">
        {currentStep === "welcome" && <WelcomeStep onNext={handleNext} />}

        {currentStep === "source" && (
          <SourceStep
            sourceType={sourceType}
            onConfirmSource={confirmSource}
            onBack={handleBack}
            onNext={handleNext}
            nextDisabled={nextDisabled}
          />
        )}

        {currentStep === "permissions" && (
          <PermissionsStep
            permissions={permissions}
            checkingPermissions={checkingPermissions}
            isRequestingPermission={isRequestingPermission}
            onCheck={checkSinglePermission}
            onRequest={requestPermission}
            onBack={handleBack}
            onNext={handleNext}
            nextDisabled={nextDisabled}
          />
        )}

        {currentStep === "readiness" && (
          <ReadinessStep
            sourceType={sourceType}
            onBack={handleBack}
            onNext={handleNext}
            nextDisabled={nextDisabled}
            continueError={stepError}
            onReportProblem={() => onReportOpenChange(true)}
            local={local}
            cloud={cloud}
            remote={remote}
          />
        )}

        {currentStep === "hotkey" && (
          <HotkeyStep
            hotkey={hotkey}
            holdToTalk={holdToTalk}
            capturedBareModifier={capturedBareModifier}
            hotkeyCheck={hotkeyCheck}
            usesDefaultHotkey={usesDefaultHotkey}
            onHotkeyChange={onHotkeyChange}
            onEditingChange={onEditingChange}
            onBareModifier={onBareModifier}
            onHoldToTalkChange={onHoldToTalkChange}
            saveError={stepError}
            saving={isSavingHotkey}
            onContinueWithDefaultHotkey={onContinueWithDefaultHotkey}
            onReportProblem={() => onReportOpenChange(true)}
            onBack={handleBack}
            onNext={handleNext}
            nextDisabled={nextDisabled}
          />
        )}

        {currentStep === "success" && (
          <SuccessStep
            capturedBareModifier={capturedBareModifier}
            holdToTalk={holdToTalk}
            hotkey={hotkey}
            telemetryOptIn={telemetryOptIn}
            analyticsOptIn={analyticsOptIn}
            isSavingCompletion={isSavingCompletion}
            onTelemetryChange={onTelemetryChange}
            onAnalyticsChange={onAnalyticsChange}
            onComplete={async () => {
              await completeOnboarding();
            }}
            finishError={stepError}
            onOpenAnyway={onOpenAnyway}
            onReportProblem={() => onReportOpenChange(true)}
            licenseBlocked={licenseBlocked}
            onBuy={() => void openPurchasePage()}
            onHaveKey={async () => {
              if (await completeOnboarding()) {
                focusLicenseKeyOnOpen();
                props.onShowLicense?.();
              }
            }}
          />
        )}
      </main>

      <Dialog open={isReportOpen} onOpenChange={onReportOpenChange}>
        <DialogContent className="max-h-[calc(100vh-2rem)] overflow-y-auto sm:max-w-2xl">
          <DialogTitle className="sr-only">Report a problem</DialogTitle>
          <ReportProblemSection />
        </DialogContent>
      </Dialog>
    </div>
  );
};
