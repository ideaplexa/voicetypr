import { ApiKeyModal } from "@/components/ApiKeyModal";
import { SonioxStorageCard } from "@/components/SonioxStorageCard";
import { RadioGroup } from "@base-ui/react/radio-group";
import { CloudModelCard, isConnectedProvider } from "./CloudModelCard";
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
  /** Why cloud transcription is off, when it is. */
  blocked?: string;
}

/** The Cloud tab: providers with a saved key first, then the ones still to add. */
export function CloudProvidersPanel({
  providers,
  value,
  onValueChange,
  blocked,
  ...bindings
}: CloudProvidersPanelProps) {
  const groups = [
    { title: "Connected", entries: providers.filter(([, model]) => isConnectedProvider(model)) },
    {
      title: "Add a provider",
      entries: providers.filter(([, model]) => !isConnectedProvider(model)),
    },
  ].filter((group) => group.entries.length > 0);

  return (
    <section className="flex flex-col gap-3">
      <p className="text-xs leading-[normal] text-muted-foreground">
        Uses your own account. Audio goes to the provider you pick, and your Dictionary words may go
        with it.
      </p>
      {blocked ? (
        <p role="status" className="text-xs font-medium text-foreground">
          {blocked}
        </p>
      ) : null}
      <RadioGroup
        aria-label="Cloud providers"
        value={value}
        onValueChange={onValueChange}
        disabled={Boolean(blocked)}
        className="flex flex-col gap-5"
      >
        {groups.map((group) => (
          <div key={group.title} role="group" aria-label={group.title}>
            <h3 className="mb-2 text-[11px] font-semibold uppercase tracking-wide text-muted-foreground">
              {group.title}
            </h3>
            <div className="divide-y divide-border overflow-hidden rounded-[14px] border border-border bg-card">
              {group.entries.map(([name, model]) => (
                <CloudModelCard
                  key={name}
                  name={name}
                  model={model}
                  blocked={Boolean(blocked)}
                  currentModel={bindings.currentModel}
                  activeRemoteServer={bindings.activeRemoteServer}
                  onSelect={bindings.onSelect}
                  clearActiveRemote={bindings.clearActiveRemote}
                  openCloudModal={bindings.cloud.openCloudModal}
                  onDisconnect={bindings.cloud.handleCloudDisconnect}
                  onModelChange={bindings.cloud.handleCloudModelChange}
                  footer={
                    name === "soniox" && !blocked && isConnectedProvider(model) ? (
                      <SonioxStorageCard />
                    ) : undefined
                  }
                />
              ))}
            </div>
          </div>
        ))}
        {providers.length === 0 ? (
          <p className="text-sm text-muted-foreground">No cloud providers available.</p>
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
          ? "Paste a new key to replace the current one."
          : `Enter your ${cloud.activeProvider.providerName} API key to enable cloud transcription. Your key is encrypted and stays on this computer.`
      }
      submitLabel={cloud.cloudModal?.mode === "update" ? "Update API Key" : "Save API Key"}
      docsUrl={cloud.activeProvider.docsUrl}
    />
  );
}
