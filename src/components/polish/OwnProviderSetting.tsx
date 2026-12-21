import { AlertTriangle, Bot, X } from "lucide-react";
import { SettingsCard } from "@/components/settings/settings-ui";
import { Switch } from "@/components/settings/SettingsSwitch";
import { useEnhancementsStore } from "@/state/enhancements";

const API_KEY_AUTH_COPY = "Polish failed. Your API key was rejected. Update it in provider settings.";
const CLI_AUTH_PREFIX = "Sign in required — run ";

function authBannerCopy(message: string) {
  return message.startsWith(CLI_AUTH_PREFIX) ? message : API_KEY_AUTH_COPY;
}

export function OwnProviderSetting({
  enabled,
  hasSelectedModel,
  providerName,
  modelName,
  reasoningName,
  connectionLabel,
  onCheckedChange,
  onOpenProviderSetup,
}: {
  enabled: boolean;
  hasSelectedModel: boolean;
  providerName: string;
  modelName: string;
  reasoningName: string;
  connectionLabel: string;
  onCheckedChange: (enabled: boolean) => void;
  onOpenProviderSetup: () => void;
}) {
  const polishError = useEnhancementsStore((state) => state.polishError);
  const clearPolishError = useEnhancementsStore((state) => state.clearPolishError);
  const selection = [providerName, modelName, reasoningName].filter(Boolean).join(" · ");

  return (
    <section aria-label="Provider">
      <SettingsCard
        title="AI Polish"
        action={<Switch
          id="polish-enabled"
          aria-label="Enable AI Polish"
          checked={enabled}
          onCheckedChange={(checked) => {
            if (checked && !hasSelectedModel) onOpenProviderSetup();
            else onCheckedChange(checked);
          }}
        />}
      >
        <div className="mt-3 space-y-3">
          {polishError && (
            <div role="alert" className="flex items-start gap-2 rounded-[10px] bg-warn-bg p-3 text-xs text-muted-foreground">
              <AlertTriangle className="size-4 shrink-0 text-warn" aria-hidden />
              <span className="flex-1">{polishError.kind === "auth" ? authBannerCopy(polishError.message) : polishError.message}</span>
              <button type="button" aria-label="Dismiss Polish error" onClick={clearPolishError}>
                <X className="size-4" aria-hidden />
              </button>
            </div>
          )}
          <button
            type="button"
            aria-label="Choose provider and model"
            onClick={onOpenProviderSetup}
            className="flex w-full items-center gap-3 rounded-[10px] bg-muted p-3 text-left hover:bg-muted/80 focus-visible:ring-2 focus-visible:ring-ring"
          >
            <Bot className="size-4 shrink-0 text-sage" aria-hidden />
            <div className="min-w-0 flex-1">
              <p className="break-words text-[13px] font-medium text-foreground">
                {hasSelectedModel ? selection
                  : "Connect a cloud API key or a local CLI agent like Claude Code to turn on Polish."}
              </p>
              {hasSelectedModel && <p className="text-xs text-muted-foreground">{connectionLabel}</p>}
            </div>
            <span className="rounded-[10px] border border-border bg-card px-3 py-1.5 text-sm font-medium text-foreground">
              {hasSelectedModel ? "Change" : "Connect"}
            </span>
          </button>
        </div>
      </SettingsCard>
    </section>
  );
}
