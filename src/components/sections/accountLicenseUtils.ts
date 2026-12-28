import { open } from "@tauri-apps/plugin-shell";
import { toast } from "sonner";
import { createLogger } from "@/lib/logger";
import type { LicenseStatus } from "@/types";

const log = createLogger("account");

export const MANAGE_LICENSE_URL = "https://polar.sh/ideaplexa/portal";

export function trialDaysLabel(days: number | undefined): string | undefined {
  if (days === undefined) return undefined;
  if (days <= 0) return "Ends today";
  return `${days} day${days === 1 ? "" : "s"} left`;
}

export async function openExternalLink(url: string) {
  try {
    await open(url);
  } catch (error) {
    log.error("Failed to open external link:", error);
    toast.error("Failed to open link");
  }
}

export function formatLicenseStatus(status: LicenseStatus | null, isLoading: boolean): string {
  if (isLoading) return "Loading...";
  if (!status) return "Unknown";

  switch (status.status) {
    case "licensed":
      return `Licensed`;
    case "trial":
      return "Free trial";
    case "expired":
      return "Trial ended";
    case "none":
      return "No License";
    default:
      return "Unknown";
  }
}

export function getStatusBadgeVariant(
  status: LicenseStatus | null,
): "default" | "secondary" | "destructive" | "outline" {
  if (!status) return "secondary";

  switch (status.status) {
    case "licensed":
      return "default";
    case "trial":
      return "secondary";
    case "expired":
      return "destructive";
    case "none":
      return "outline";
    default:
      return "secondary";
  }
}
