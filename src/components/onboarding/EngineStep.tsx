import type { SourceType } from "@/components/onboarding/onboardingTypes";
import { FrameHeading, PrimaryButton } from "@/components/onboarding/Frame";
import { LanguagePicker } from "@/components/onboarding/LanguagePicker";
import { ReadinessCloudPanel, type ReadinessCloudPanelProps } from "@/components/onboarding/ReadinessCloudPanel";
import { ReadinessLocalPanel, type ReadinessLocalPanelProps } from "@/components/onboarding/ReadinessLocalPanel";
import { ReadinessRemotePanel, type ReadinessRemotePanelProps } from "@/components/onboarding/ReadinessRemotePanel";
import { getCloudProviderByModel } from "@/lib/cloudProviders";
import { cn } from "@/lib/utils";
import type { ReactNode } from "react";

/** Step 4: spoken language plus the selected local, cloud or remote voice setup. */
export function EngineStep({
  sourceType,
  local,
  cloud,
  remote,
  warning,
  ready,
  busy,
  language,
  onLanguageChange,
  onNext,
}: {
  sourceType: SourceType;
  local: ReadinessLocalPanelProps;
  cloud: ReadinessCloudPanelProps;
  remote: ReadinessRemotePanelProps;
  warning?: ReactNode;
  /** False while the chosen source is not yet usable. */
  ready: boolean;
  busy: boolean;
  language: string;
  onLanguageChange: (value: string) => void;
  onNext: () => void;
}) {
  const activeLocal = local.preparing ?? local.currentModel ?? local.recommendedModel;
  const downloading =
    sourceType === "local" &&
    Boolean(
      activeLocal &&
        !local.downloadErrors[activeLocal] &&
        (activeLocal in local.downloadProgress || local.verifyingModels.has(activeLocal)),
    );
  const cloudProvider = cloud.currentModel ? getCloudProviderByModel(cloud.currentModel) : undefined;
  // Nothing downloads until this button, or the model's own Download, is pressed.
  const toDownload = sourceType === "local" && !downloading && Boolean(activeLocal && local.models[activeLocal]?.downloaded === false);
  const cta = downloading
    ? "Continue while it downloads"
    : toDownload
      ? "Download and continue"
    : sourceType === "cloud" && ready && cloudProvider
      ? `Continue with ${cloudProvider.providerName}`
      : "Continue";
  const title = sourceType === "local" ? "Set up your voice" : sourceType === "cloud" ? "Connect your cloud provider" : "Use your other computer";
  const line = sourceType === "local"
    ? "Pick the language you speak and the model that writes it down."
    : sourceType === "cloud"
      ? "Choose the account that transcribes for you. Your key is encrypted and stays on this computer."
      : "Voicetypr sends the sound over your network and the words come back.";

  const languagePart = (
    <div className="flex min-w-0 flex-1 flex-col gap-3">
      <div className="flex flex-col gap-1.5">
        <h3 className="text-[17px] font-semibold text-foreground">You speak</h3>
        <p className="text-sm text-muted-foreground">Choose the language you dictate most.</p>
      </div>
      <LanguagePicker compact language={language} disabled={busy} onLanguageChange={onLanguageChange} />
    </div>
  );

  return (
    <section className={cn("flex flex-col items-center gap-[26px]", sourceType === "local" ? "w-[920px]" : "w-[680px]")}>
      <FrameHeading title={title} line={line} />
      {sourceType === "local" ? (
        <div className="grid grid-cols-[360px_minmax(0,1fr)] items-start gap-6 self-stretch">
          {languagePart}
          <ReadinessLocalPanel {...local} />
        </div>
      ) : null}
      {sourceType === "cloud" ? (
        <>
          <div className="flex flex-col gap-3 self-stretch">
            <div className="flex flex-col gap-1.5">
              <h3 className="text-[17px] font-semibold text-foreground">Choose a provider</h3>
              <p className="text-sm text-muted-foreground">Realtime models transcribe while you speak. Batch models transcribe after you stop.</p>
            </div>
            <ReadinessCloudPanel {...cloud} />
          </div>
          {languagePart}
        </>
      ) : null}
      {sourceType === "remote" ? <ReadinessRemotePanel {...remote} /> : null}
      {warning}
      <PrimaryButton disabled={busy || !ready} onClick={onNext}>{cta}</PrimaryButton>
    </section>
  );
}
