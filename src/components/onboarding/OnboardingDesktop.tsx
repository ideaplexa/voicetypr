import { useEffect, useRef, useState, type ReactNode } from "react";
import { CircleCheck, Download } from "lucide-react";
import type { ScreenId } from "@/components/navigation";
import { EngineStep } from "@/components/onboarding/EngineStep";
import { Frame, FrameChip, QuietButton, QuietNext } from "@/components/onboarding/Frame";
import { GetHelpButton, GetHelpContext, setupReportMessage, type SetupProblem } from "@/components/onboarding/GetHelp";
import { HotkeyStep } from "@/components/onboarding/HotkeyStep";
import { LicenseStep } from "@/components/onboarding/LicenseStep";
import { PolishStep } from "@/components/onboarding/PolishStep";
import { PromiseStep } from "@/components/onboarding/PromiseStep";
import { SetupStep } from "@/components/onboarding/SetupStep";
import { TryStep } from "@/components/onboarding/TryStep";
import { useTryAllowance, type FirstDictation } from "@/components/onboarding/useFirstDictation";
import { VoiceSourceStep } from "@/components/onboarding/VoiceSourceStep";
import { formatBareModifierLabel, type OnboardingDesktopProps, type Step } from "@/components/onboarding/onboardingTypes";
import { useOnboardingDesktop } from "@/components/onboarding/useOnboardingDesktop";
import { SETUP_STEPS, SETUP_TOTAL } from "@/components/onboarding/setupSteps";
import { useSetupExits } from "@/components/onboarding/useSetupExits";
import { showDownloadFailuresOnScreen } from "@/hooks/useModelManagement";
import { shownLocalModels } from "@/components/onboarding/ReadinessLocalPanel";
import { ReportProblemSection } from "@/components/sections/ReportProblemSection";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Button } from "@/components/settings/SettingsButton";
import { languages } from "@/components/languages";
import { useSettings } from "@/contexts/SettingsContext";
import { isMacOS } from "@/lib/platform";
import { shortcutKeyCaps } from "@/lib/shortcut-key-caps";
import type { AISettings } from "@/types/ai";
import { invoke } from "@tauri-apps/api/core";

const noop = async () => {};
const CHIP_STEPS: Step[] = ["permissions", "shortcut", "polish", "try"];
const AI_NAMES: Record<string, string> = {
  "claude-code": "Claude Code",
  codex: "Codex",
  opencode: "OpenCode",
  pi: "pi",
  omp: "omp",
  fx: "fx",
  agy: "Antigravity",
  openai: "OpenAI",
  anthropic: "Anthropic",
  gemini: "Gemini",
  groq: "Groq",
  openrouter: "OpenRouter",
};

export const OnboardingDesktop = function OnboardingDesktop(props: OnboardingDesktopProps) {
  const { licenseStatus, licenseCheckFailed, onStartTrial, onActivateLicense, onRecheckLicense, onOpenPricing } = props;
  const flow = useOnboardingDesktop(props);
  const exits = useSetupExits(flow, props);
  const { currentStep, sourceType, preparation, sourceReady, local, permissions, hotkey, holdToTalk, tapOrHold, capturedBareModifier } = flow;
  const { settings } = useSettings();

  const [busy, setBusy] = useState(false);
  const [editingShortcut, setEditingShortcut] = useState(false);
  const [firstTry, setFirstTry] = useState<FirstDictation | null>(null);
  const tries = useTryAllowance();
  const [remembered, setRemembered] = useState<ScreenId | null>(null);
  const [trialPending, setTrialPending] = useState(false);
  const [unlockedHere, setUnlockedHere] = useState(false);
  const [polishProvider, setPolishProvider] = useState<string | null>(null);
  // What the report starts with: the failed step from Get help, nothing from Report a problem.
  const [reportMessage, setReportMessage] = useState("");
  const openReport = (message = "") => {
    setReportMessage(message);
    flow.onReportOpenChange(true);
  };

  // The models whose failed download this screen shows with its reason and Retry; everywhere else,
  // the chip included, the toast says it.
  const failuresOnScreen = sourceType !== "local" ? ""
    : currentStep === "engine" ? shownLocalModels(local.localModelNames, local.recommendedModel, local.models).join("\n")
    : currentStep === "try" && !local.localReady && preparation.name ? preparation.name
    : "";
  useEffect(() => (failuresOnScreen ? showDownloadFailuresOnScreen(failuresOnScreen.split("\n")) : undefined), [failuresOnScreen]);

  // Reaching the final step rechecks the license once per visit, so a status that changed since launch is what it shows.
  const onPaidStep = currentStep === "buy";
  const recheckedThisVisit = useRef(false);
  useEffect(() => {
    if (!onPaidStep) {
      recheckedThisVisit.current = false;
      return;
    }
    if (recheckedThisVisit.current) return;
    recheckedThisVisit.current = true;
    // A failed check already on screen has its own Recheck.
    if (!licenseCheckFailed) void onRecheckLicense?.();
  }, [onPaidStep, licenseCheckFailed, onRecheckLicense]);

  useEffect(() => {
    if (currentStep !== "buy") return;
    let cancelled = false;
    void invoke<AISettings>("get_ai_settings")
      .then((ai) => {
        if (!cancelled) setPolishProvider(ai.enabled && ai.provider ? (AI_NAMES[ai.provider] ?? ai.provider) : null);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [currentStep]);

  const caps = capturedBareModifier
    ? [formatBareModifierLabel(capturedBareModifier)]
    : shortcutKeyCaps(hotkey, isMacOS ? "darwin" : "windows");
  const shortcutLabel = caps.join(" + ");
  // One step action at a time: Continue and Back never overlap.
  const run = async (action: () => Promise<void>) => {
    if (busy) return;
    setBusy(true);
    try { await action(); } finally { setBusy(false); }
  };
  const next = () => void run(flow.handleNext);

  const modelName = local.localReady ? local.currentModel : preparation.name;
  const model = modelName ? local.models[modelName] : undefined;
  const progress = modelName ? local.downloadProgress[modelName] : undefined;
  const downloadError = modelName ? local.downloadErrors[modelName] : undefined;
  const verifying = !downloadError && !!modelName && local.verifyingModels.has(modelName);
  const downloadStarted = progress !== undefined || !!downloadError || verifying;
  // The chip follows a download that is running, checked, stopped or done; the first try's own card replaces it there.
  const chipShown = local.localReady ? true : downloadStarted && currentStep !== "try";
  const chip = sourceType === "local" && model && CHIP_STEPS.includes(currentStep) && chipShown ? (
    local.localReady ? (
      <FrameChip icon={<CircleCheck aria-hidden="true" className="size-[13px] text-sage" />}>{model.display_name} is ready</FrameChip>
    ) : (
      <FrameChip icon={<Download aria-hidden="true" className="size-[13px] text-sage" />}>
        {model.display_name} · {downloadError ? "download stopped" : verifying ? "checking" : `${Math.round(progress ?? 0)}%`}
      </FrameChip>
    )
  ) : null;

  const warned = preparation.warningModel ? local.models[preparation.warningModel] : undefined;
  const languageWarning = warned && sourceType === "local" ? (
    <div role="alert" className="flex flex-col items-center gap-3 text-sm">
      <p>{warned.display_name} doesn't support your chosen language. Download it without selecting it?</p>
      <div className="flex gap-2">
        <Button variant="outline" onClick={preparation.dismissWarning}>Cancel</Button>
        <Button onClick={preparation.confirmDownload}>Download anyway</Button>
      </div>
    </div>
  ) : null;

  const skipStep = () => void run(exits.skip);
  // A failed step names why, with its one way on: the recovery, otherwise Skip
  // this step; null when the recovery is already on the step. Get help opens the report about it.
  const stepNotice = (hint: string, action?: ReactNode, reason = flow.stepError) => reason ? (
    <div role="alert" className="flex flex-col items-center gap-3 text-center text-sm">
      <p>
        <span className="font-semibold text-foreground">{reason}</span> {hint}
      </p>
      {action !== undefined ? action : exits.canSkip ? <Button variant="outline" disabled={busy} onClick={skipStep}>Skip this step</Button> : null}
      <GetHelpButton problem={currentStep === "shortcut" ? "shortcut" : "step"} />
    </div>
  ) : null;

  const currentModel = settings?.current_model ? local.models[settings.current_model] : undefined;
  const languageLabel = languages.find((item) => item.value === preparation.language)?.label ?? preparation.language;
  const voiceEngineLabel = sourceType === "remote"
    ? (flow.remote.remoteServers.find((server) => server.id === flow.remote.activeRemoteServerId)?.name || "Another computer")
    : (currentModel?.display_name ?? (sourceType === "cloud" ? "Cloud" : "Not chosen yet"));
  const summary: [string, string][] = [
    ["Microphone", settings?.selected_microphone || "System default"],
    ["Voice engine", `${voiceEngineLabel} · ${languageLabel}`],
    ["Polish", polishProvider ?? "Off"],
  ];

  let frame: { back?: () => void; footer?: ReactNode; body: ReactNode; notice?: ReactNode };
  frame = { back: () => void run(flow.handleBack), body: null };
  switch (currentStep) {
    case "promise":
      frame.back = undefined;
      frame.body = <PromiseStep busy={busy || preparation.savingLanguage} onBegin={next} />;
      break;
    case "permissions":
    case "shortcut":
      if (currentStep === "shortcut" && editingShortcut) frame.back = undefined;
      frame.body = (
        <SetupStep
          part={currentStep}
          caps={caps}
          holdToTalk={holdToTalk}
          onHoldToTalkChange={flow.onHoldToTalkChange}
          tapOrHold={tapOrHold}
          permissions={permissions}
          isRequestingPermission={flow.isRequestingPermission}
          onRequest={flow.requestPermission}
          editor={editingShortcut ? (
            <HotkeyStep
              hotkey={hotkey}
              holdToTalk={holdToTalk}
              capturedBareModifier={capturedBareModifier}
              onHotkeyChange={flow.onHotkeyChange}
              onEditingChange={flow.onEditingChange}
              onBareModifier={flow.onBareModifier}
              onHoldToTalkChange={flow.onHoldToTalkChange}
              onBack={() => {
                flow.onEditingChange(false);
                setEditingShortcut(false);
              }}
              onNext={() => void run(async () => {
                if (await flow.saveShortcut()) setEditingShortcut(false);
              })}
              nextDisabled={flow.isEditingHotkey || busy}
              saving={busy}
            />
          ) : null}
          notice={currentStep === "shortcut" ? stepNotice(
            "Pick another shortcut, or use the default and change it later in Recording.",
            <Button
              variant="outline"
              disabled={busy}
              onClick={() => void run(async () => {
                await exits.skip();
                setEditingShortcut(false);
              })}
            >
              Use {shortcutKeyCaps(flow.defaultShortcut, isMacOS ? "darwin" : "windows").join(" + ")}
            </Button>,
          ) : null}
          onChangeShortcut={() => setEditingShortcut(true)}
          onSkipAccessibility={next}
          onNext={next}
          nextDisabled={flow.nextDisabled}
          saving={busy}
        />
      );
      break;
    case "source":
      frame.body = (
        <VoiceSourceStep sourceType={sourceType} busy={busy || flow.nextDisabled} onConfirmSource={flow.confirmSource} onNext={next} />
      );
      break;
    case "engine":
      frame.body = (
        <EngineStep
          sourceType={sourceType}
          local={local}
          cloud={flow.cloud}
          remote={flow.remote}
          warning={languageWarning ?? stepNotice(
            sourceType === "local" || sourceReady ? "Check your connection and click Continue to try again." : "Check the key or connection and try again.",
          )}
          ready={sourceType === "local" || sourceReady}
          busy={busy || flow.nextDisabled}
          language={preparation.language}
          onLanguageChange={(value) => void preparation.changeLanguage(value)
            .then((saved) => flow.failStep(saved ? null : "Voicetypr couldn’t save your language."))}
          onNext={next}
        />
      );
      break;
    case "polish":
      frame.body = (
        <PolishStep
          busy={busy || exits.leaving}
          onSkip={skipStep}
          onNext={next}
        />
      );
      break;
    case "try":
      frame.body = (
        <TryStep
          tries={tries}
          caps={caps}
          holdToTalk={holdToTalk}
          engineReady={sourceReady}
          download={sourceType === "local" && model && !local.localReady && downloadStarted ? {
            model: model.display_name,
            progress,
            size: model.size,
            error: downloadError,
            verifying,
            onRetry: () => { if (preparation.name) local.onDownload(preparation.name); },
          } : null}
          microphone={permissions.microphone.status}
          clickToTalk={!isMacOS || permissions.accessibility.status !== "granted"}
          pasteYourself={isMacOS && permissions.accessibility.status !== "granted"}
          language={preparation.language}
          onAllowMicrophone={flow.ensureMicrophone}
          onResult={setFirstTry}
          result={firstTry}
          onTryAgain={() => setFirstTry(null)}
          onContinue={next}
          onChooseEngine={() => flow.goTo("source")}
          onSkip={skipStep}
          paused={flow.isReportOpen}
        />
      );
      break;
    case "buy":
      frame.body = (
        <LicenseStep
          licenseStatus={licenseStatus}
          licenseCheckFailed={licenseCheckFailed}
          pending={trialPending}
          summary={summary}
          caps={caps}
          holdToTalk={holdToTalk}
          saving={flow.isSavingCompletion}
          telemetryChecked={flow.telemetryOptIn}
          telemetryDisabled={flow.isSavingCompletion}
          onTelemetryChange={flow.onTelemetryChange}
          onBuy={() => void (onOpenPricing ?? noop)()}
          onStartTrial={async (name, email) => {
            setTrialPending(true);
            return await (onStartTrial ?? (async () => "trial_failed" as const))(name, email)
              .finally(() => setTrialPending(false));
          }}
          onActivateLicense={onActivateLicense}
          onUnlocked={() => setUnlockedHere(true)}
          onRecheckLicense={onRecheckLicense}
          onFinish={() => void flow.completeOnboarding(remembered ?? undefined)}
          onOpenGuide={() => {
            setRemembered("capabilities");
            void flow.completeOnboarding("capabilities");
          }}
          notice={stepNotice(
            flow.onOpenAnyway
              ? "Click Start using Voicetypr to try again, or open Voicetypr now. Until setup is saved, some things such as choosing a microphone may not work, and setup will show again next time."
              : "Click Start using Voicetypr to try again.",
            flow.onOpenAnyway ? (
              <Button variant="outline" disabled={flow.isSavingCompletion} onClick={flow.onOpenAnyway}>
                Open Voicetypr anyway
              </Button>
            ) : null,
          )}
        />
      );
      break;
  }

  // A failure on a step that has no place of its own for it shows under the step.
  frame.notice ??= ["engine", "shortcut", "buy"].includes(currentStep) ? null : stepNotice("");

  // The ways out are always in the same place, the foot of the window opposite Back:
  // Report a problem, Finish later, then Skip for now. All three wait while the shortcut editor captures keys.
  const leaveDisabled = busy || exits.leaving || flow.selectingRemote || flow.isSavingCompletion;
  // The permissions screen has its own skip while Accessibility is off; one is enough.
  const ownSkip = currentStep === "permissions" && isMacOS && permissions.accessibility.status !== "granted" && !flow.nextDisabled;
  // "You're Ready" has nothing left to finish.
  const ready = currentStep === "buy" && (unlockedHere || licenseStatus?.status === "licensed" || licenseStatus?.status === "trial");
  const right = flow.isEditingHotkey ? null : (
    <div className="flex items-center gap-6">
      <QuietButton className="py-1.5 font-normal" onClick={() => openReport()}>Report a problem</QuietButton>
      {exits.canFinishLater && !ready ? (
        <QuietButton className="py-1.5" disabled={leaveDisabled} onClick={() => void exits.finishLater()}>Finish later</QuietButton>
      ) : null}
      {exits.canSkip && currentStep !== "polish" && !ownSkip ? <QuietNext disabled={leaveDisabled} onClick={skipStep}>Skip for now</QuietNext> : null}
    </div>
  );

  const step = SETUP_STEPS[currentStep].progress;
  // Like Report a problem, never offered while the shortcut editor captures keys.
  const getHelp = flow.isEditingHotkey ? null : (problem: SetupProblem) => openReport(setupReportMessage(currentStep, problem));
  return (
    <GetHelpContext value={getHelp}>
      <Frame
        step={currentStep}
        progress={{ done: step, total: SETUP_TOTAL }}
        chip={chip}
        note={exits.noteText(shortcutLabel)}
        onBack={frame.back}
        backDisabled={busy || trialPending || flow.selectingRemote || flow.isSavingCompletion}
        right={right}
        footer={frame.footer}
      >
        {frame.notice ? (
          <div className="flex flex-col items-center gap-6">
            {frame.body}
            {frame.notice}
          </div>
        ) : frame.body}
      </Frame>
      <Dialog open={flow.isReportOpen} onOpenChange={flow.onReportOpenChange}>
        <DialogContent className="max-h-[calc(100vh-2rem)] overflow-y-auto sm:max-w-xl">
          <DialogHeader>
            <DialogTitle>Report a problem</DialogTitle>
            <DialogDescription>Tell us what happened. We never see your audio or transcripts.</DialogDescription>
          </DialogHeader>
          <ReportProblemSection formOnly initialMessage={reportMessage} />
        </DialogContent>
      </Dialog>
    </GetHelpContext>
  );
};
