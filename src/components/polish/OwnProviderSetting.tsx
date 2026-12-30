import { AlertTriangle, X } from "lucide-react";
import { ProviderBrandIcon } from "@/components/icons/BrandMarks";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { useEnhancementsStore } from "@/state/enhancements";

const API_KEY_AUTH_COPY = "Polish failed. Your API key was rejected.";
const CLI_AUTH_PREFIX = "Sign in required — run ";

function authBannerCopy(message: string) {
  return message.startsWith(CLI_AUTH_PREFIX) ? message : API_KEY_AUTH_COPY;
}

export type PolishProviderStatus = "ready" | "update_required" | "needs_setup" | "problem" | "blocked";

const STATUS_COPY: Record<PolishProviderStatus, { label: string; className: string }> = {
  ready: { label: "Ready", className: "border-transparent bg-sage-bg text-sage" },
  update_required: { label: "Update required", className: "border-transparent bg-warn-bg text-warn" },
  needs_setup: { label: "Needs setup", className: "border-border bg-muted/60 text-muted-foreground" },
  blocked: { label: "Blocked", className: "border-transparent bg-warn-bg text-warn" },
  problem: { label: "Problem", className: "border-transparent bg-destructive/10 text-destructive" },
};

/** The single active-provider row at the top of the calm Polish surface. */
export function OwnProviderSetting({
  providerId,
  providerName,
  modelName,
  reasoningName,
  connectionLabel,
  status,
  onOpenProviderSetup,
}: {
  providerId: string;
  providerName: string;
  modelName: string;
  reasoningName?: string;
  connectionLabel: string;
  status: PolishProviderStatus;
  onOpenProviderSetup: () => void;
}) {
  const polishError = useEnhancementsStore((state) => state.polishError);
  const clearPolishError = useEnhancementsStore((state) => state.clearPolishError);
  const modelLine = [modelName, reasoningName].filter(Boolean).join(" · ");
  const statusCopy = STATUS_COPY[status];

  return (
    <div role="group" className="border-t border-border px-4 py-3 first:border-t-0 sm:px-5" aria-label="Provider">
      {polishError ? (
        <div role="alert" className="mb-3 flex items-start gap-2 rounded-[10px] bg-warn-bg p-3 text-xs text-muted-foreground">
          <AlertTriangle className="size-4 shrink-0 text-warn" aria-hidden />
          <span className="flex-1">
            {polishError.kind === "auth" ? authBannerCopy(polishError.message) : polishError.message}
          </span>
          {polishError.kind === "auth" && !polishError.message.startsWith(CLI_AUTH_PREFIX) ? (
            <button type="button" className="font-medium text-foreground underline" onClick={onOpenProviderSetup}>
              Update key
            </button>
          ) : null}
          <button type="button" aria-label="Dismiss Polish error" onClick={clearPolishError}>
            <X className="size-4" aria-hidden />
          </button>
        </div>
      ) : null}
      <div className="flex min-w-0 items-center gap-3">
        <ProviderBrandIcon providerId={providerId} size={8} />
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-2">
            <h2 className="shrink-0 text-[13.5px] font-medium text-foreground">Polish with</h2>
            <Badge variant="secondary" className={cn("font-medium", statusCopy.className)}>
              {statusCopy.label}
            </Badge>
          </div>
          <p className="mt-1 truncate text-[13px] font-medium text-foreground">{providerName}</p>
          <p className="truncate text-xs text-muted-foreground">
            {modelLine ? `${modelLine} · ${connectionLabel}` : connectionLabel}
          </p>
        </div>
        <Button type="button" size="sm" variant="outline" aria-label="Choose provider and model" onClick={onOpenProviderSetup}>
          Change
        </Button>
      </div>
    </div>
  );
}
