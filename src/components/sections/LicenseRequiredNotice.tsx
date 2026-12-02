import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import type { LicenseStatus } from "@/types";
import { KeyRound } from "lucide-react";

type BlockedStatus = "expired" | "none";

const COPY: Record<BlockedStatus, { title: string; description: string }> = {
  expired: {
    title: "Your free trial has ended",
    description: "To keep dictating, buy Voicetypr or enter the license key you already have.",
  },
  none: {
    title: "No active trial or license on this device",
    description:
      "Voicetypr couldn't confirm a trial or license. Check your internet connection. To keep dictating now, buy Voicetypr or enter the license key you already have.",
  },
};

/** The status when this device can't dictate for want of a trial or license. */
export function blockedLicenseStatus(status: LicenseStatus | null): BlockedStatus | null {
  return status?.status === "expired" || status?.status === "none" ? status.status : null;
}

export function LicenseRequiredNotice({
  status,
  onBuy,
  onHaveKey,
  disabled = false,
}: {
  status: BlockedStatus;
  disabled?: boolean;
  onBuy: () => void;
  onHaveKey: () => void;
}) {
  const { title, description } = COPY[status];
  return (
    <Alert className="text-left">
      <KeyRound className="size-4" />
      <AlertTitle>{title}</AlertTitle>
      <AlertDescription>
        <p>{description}</p>
        <div className="mt-3 flex flex-wrap gap-2">
          <Button size="sm" disabled={disabled} onClick={onBuy}>
            Buy now
          </Button>
          <Button size="sm" variant="outline" disabled={disabled} onClick={onHaveKey}>
            I have a key
          </Button>
        </div>
      </AlertDescription>
    </Alert>
  );
}
