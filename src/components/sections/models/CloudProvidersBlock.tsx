import { ApiKeyModal } from "@/components/ApiKeyModal";
import { SonioxStorageCard } from "@/components/SonioxStorageCard";
import { isMacOS } from "@/lib/platform";
import { RadioGroup } from "@base-ui/react/radio-group";
import { CloudModelCard } from "./CloudModelCard";
import type { CloudProvidersApi } from "./useCloudProviders";
import type { ModelEntry } from "./types";

export interface CloudCardBindings {
  currentModel?: string;
  activeRemoteServer: string | null;
  onSelect: (modelName: string) => Promise<void> | void;
  clearActiveRemote: () => Promise<void>;
  cloud: CloudProvidersApi;
}

interface CloudProvidersPanelProps extends CloudCardBindings {
  providers: ModelEntry[];
  /** RadioGroup value: the active cloud model, or "" while another family is in use. */
  value: string;
  onValueChange: (model: string) => void;
}

/** The Cloud tab: every provider with its real brand, model, and honest delivery. */
export function CloudProvidersPanel({
  providers,
  value,
  onValueChange,
  ...bindings
}: CloudProvidersPanelProps) {
  return (
    <section className="flex flex-col gap-3">
      <header>
        <h2 className="text-[15px] font-semibold text-foreground">Cloud providers</h2>
        <p className="mt-0.5 text-xs leading-[normal] text-muted-foreground">
          Uses your own account. Audio leaves this {isMacOS ? "Mac" : "PC"}. Dictionary words and
          corrections may be sent as transcription context; snippets are not sent.
        </p>
      </header>
      <RadioGroup
        aria-label="Cloud providers"
        value={value}
        onValueChange={onValueChange}
        className="divide-y divide-border overflow-hidden rounded-[14px] border border-border bg-card"
      >
        {providers.map(([name, model]) => (
          <CloudModelCard
            key={name}
            name={name}
            model={model}
            currentModel={bindings.currentModel}
            activeRemoteServer={bindings.activeRemoteServer}
            onSelect={bindings.onSelect}
            clearActiveRemote={bindings.clearActiveRemote}
            openCloudModal={bindings.cloud.openCloudModal}
            onDisconnect={bindings.cloud.handleCloudDisconnect}
            onModelChange={bindings.cloud.handleCloudModelChange}
            footer={
              name === "soniox" && model.downloaded && !model.requires_setup ? (
                <SonioxStorageCard />
              ) : undefined
            }
          />
        ))}
        {providers.length === 0 ? (
          <p className="px-4 py-3 text-sm text-muted-foreground">No cloud providers available.</p>
        ) : null}
      </RadioGroup>
    </section>
  );
}

export function CloudApiKeyModal({ cloud }: { cloud: CloudProvidersApi }) {
  if (!cloud.activeProvider) return null;

  return (
    <ApiKeyModal
      isOpen={cloud.isModalOpen}
      onClose={cloud.closeCloudModal}
      onSubmit={cloud.handleCloudKeySubmit}
      providerName={cloud.activeProvider.providerName}
      isLoading={cloud.cloudModalLoading}
      title={
        cloud.cloudModal?.mode === "update"
          ? `Update ${cloud.activeProvider.providerName} API Key`
          : `Add ${cloud.activeProvider.providerName} API Key`
      }
      description={
        cloud.cloudModal?.mode === "update"
          ? `Update your ${cloud.activeProvider.providerName} API key to keep cloud transcription running smoothly.`
          : `Enter your ${cloud.activeProvider.providerName} API key to enable cloud transcription. Your key is stored securely in the system keychain.`
      }
      submitLabel={cloud.cloudModal?.mode === "update" ? "Update API Key" : "Save API Key"}
      docsUrl={cloud.activeProvider.docsUrl}
    />
  );
}
