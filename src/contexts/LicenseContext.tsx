import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  ReactNode,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import type { LicenseStatus, TrialStartError } from "@/types";
import { toast } from "sonner";
import { getErrorMessage } from "@/utils/error";
import { createLogger } from "@/lib/logger";
import { TRIAL_NOTICE_VERSION } from "@/lib/trial-notice";
import { isMacOS } from "@/lib/platform";
import { useTauriEvent } from "@/hooks/useTauriEvent";

const log = createLogger("license");
const LICENSE_COMMAND_TIMEOUT_MS = 60_000;
const TRIAL_START_ERRORS: readonly TrialStartError[] = [
  "trial_unreachable",
  "trial_email_used",
  "trial_invalid_name",
  "trial_invalid_email",
  "trial_rate_limited",
  "trial_failed",
];

interface LicenseContextValue {
  status: LicenseStatus | null;
  isLoading: boolean;
  /** The last status check failed; the status shown may be stale. */
  checkFailed: boolean;
  checkStatus: () => Promise<void>;
  revalidateLicense: () => Promise<void>;
  startTrial: (name: string, email: string, options?: { quiet?: boolean }) => Promise<TrialStartError | null>;
  restoreLicense: () => Promise<void>;
  /** Resolves to the error in plain words, or null once the key is active. */
  activateLicense: (key: string, options?: { quiet?: boolean }) => Promise<string | null>;
  deactivateLicense: () => Promise<void>;
  openPurchasePage: () => Promise<void>;
}

const LicenseContext = createContext<LicenseContextValue | undefined>(undefined);

const withTimeout = async <T,>(promise: Promise<T>, timeoutMs: number): Promise<T> => {
  let timeoutHandle: ReturnType<typeof setTimeout> | undefined;
  const timeoutPromise = new Promise<never>((_, reject) => {
    timeoutHandle = setTimeout(
      () => reject(new Error("License status check timed out")),
      timeoutMs,
    );
  });

  try {
    return await Promise.race([promise, timeoutPromise]);
  } finally {
    clearTimeout(timeoutHandle);
  }
};

const getFriendlyLicenseError = (action: "activate" | "restore", rawMessage?: string) => {
  const lower = rawMessage?.toLowerCase() ?? "";
  const actionLabel = action === "activate" ? "activate license" : "restore license";
  const machine = isMacOS ? "Mac" : "PC";

  if (lower.includes("network error") || lower.includes("error sending request")) {
    return `Couldn’t reach Voicetypr to ${action === "activate" ? "activate your key" : "restore your license"}. Check your connection and try again.`;
  }

  if (lower.includes("already activated on another device")) {
    return `This key is already in use on another ${machine}. Deactivate it there first, or write to support@voicetypr.com.`;
  }

  if (lower.includes("maximum number of devices")) {
    return "This key is on as many devices as it covers. Free one up in Manage license, or write to support@voicetypr.com.";
  }

  if (lower.includes("invalid license key")) {
    return "That key didn’t work. Check it against your receipt email.";
  }

  if (action === "restore" && lower.includes("no license found")) {
    return "No license found. Please enter your license key manually.";
  }

  return rawMessage || `Failed to ${actionLabel}`;
};

const openPurchasePage = async () => {
  try {
    await invoke("open_purchase_page");
  } catch (error) {
    log.error("Failed to open purchase page:", error);
    // Fallback to window.open
    window.open("https://voicetypr.com/#pricing", "_blank", "noopener,noreferrer");
  }
};

export function LicenseProvider({ children }: { children: ReactNode }) {
  const [status, setStatus] = useState<LicenseStatus | null>(null);
  const [isLoading, setIsLoading] = useState(true);
  const [checkFailed, setCheckFailed] = useState(false);
  const latestCheckStatusId = useRef(0);

  const checkStatus = useCallback(async () => {
    const checkId = ++latestCheckStatusId.current;
    try {
      setIsLoading(true);
      log.debug("Checking license status...");

      const invokePromise = invoke<LicenseStatus>("check_license_status");
      invokePromise.catch(() => {
        // Prevent unhandled rejections if we time out and ignore the result.
      });

      const licenseStatus = await withTimeout(invokePromise, LICENSE_COMMAND_TIMEOUT_MS);

      if (checkId !== latestCheckStatusId.current) return;
      log.debug("License status received:", {
        status: licenseStatus.status,
        trial_days_left: licenseStatus.trial_days_left,
        license_type: licenseStatus.license_type,
        expires_at: licenseStatus.expires_at,
        verification_state: licenseStatus.verification_state,
      });
      setStatus(licenseStatus);
      setCheckFailed(false);
    } catch (error) {
      if (checkId !== latestCheckStatusId.current) return;
      setCheckFailed(true);

      if (error instanceof Error && error.message === "License status check timed out") {
        toast.error("License status check timed out. Please try again.");
        return;
      }

      const message = getErrorMessage(error, "Failed to check license status");
      log.error("Failed to check license status:", error);
      toast.error(message);
    } finally {
      if (checkId === latestCheckStatusId.current) {
        setIsLoading(false);
      }
    }
  }, []);

  const revalidateLicense = useCallback(async () => {
    const checkId = ++latestCheckStatusId.current;
    try {
      setIsLoading(true);
      const invokePromise = invoke<LicenseStatus>("revalidate_license");
      invokePromise.catch(() => {
        // Prevent unhandled rejections if the UI timeout wins the race.
      });
      const licenseStatus = await withTimeout(invokePromise, LICENSE_COMMAND_TIMEOUT_MS);
      if (checkId !== latestCheckStatusId.current) return;
      setStatus(licenseStatus);
      setCheckFailed(false);

      if (licenseStatus.verification_state === "verified") {
        toast.success("License verified");
      } else {
        toast.info("Couldn’t verify the license yet. Offline access remains available.");
      }
    } catch (error: unknown) {
      if (checkId !== latestCheckStatusId.current) return;
      setCheckFailed(true);
      const message = getErrorMessage(error, "Failed to revalidate license");
      log.error("Failed to revalidate license:", error);
      toast.error(message);
    } finally {
      if (checkId === latestCheckStatusId.current) {
        setIsLoading(false);
      }
    }
  }, []);

  const startTrial = useCallback(async (name: string, email: string, options?: { quiet?: boolean }): Promise<TrialStartError | null> => {
    const checkId = ++latestCheckStatusId.current;
    try {
      setIsLoading(true);
      const licenseStatus = await invoke<LicenseStatus>("start_trial", { name, email, noticeVersion: TRIAL_NOTICE_VERSION });
      if (checkId === latestCheckStatusId.current) {
        setStatus(licenseStatus);
        setCheckFailed(false);
      }
      if (licenseStatus.status === "trial" && !options?.quiet) toast.success("Your free trial has started");
      return licenseStatus.status === "trial" || licenseStatus.status === "licensed" ? null : "trial_failed";
    } catch (error: unknown) {
      const code = TRIAL_START_ERRORS.find((known) => known === error) ?? "trial_failed";
      log.error("Failed to start trial:", code);
      return code;
    } finally {
      if (checkId === latestCheckStatusId.current) {
        setIsLoading(false);
      }
    }
  }, []);

  const restoreLicense = useCallback(async () => {
    const checkId = ++latestCheckStatusId.current;
    try {
      setIsLoading(true);
      const licenseStatus = await invoke<LicenseStatus>("restore_license");
      if (checkId === latestCheckStatusId.current) {
        setStatus(licenseStatus);
        setCheckFailed(false);
      }
      toast.success("License restored successfully");
    } catch (error: unknown) {
      const message = getErrorMessage(error);
      log.error("Failed to restore license:", error);
      toast.error(getFriendlyLicenseError("restore", message));
    } finally {
      if (checkId === latestCheckStatusId.current) {
        setIsLoading(false);
      }
    }
  }, []);

  const activateLicense = useCallback(async (key: string, options?: { quiet?: boolean }) => {
    const checkId = ++latestCheckStatusId.current;
    try {
      setIsLoading(true);
      const licenseStatus = await invoke<LicenseStatus>("activate_license", { licenseKey: key });
      if (checkId === latestCheckStatusId.current) {
        setStatus(licenseStatus);
        setCheckFailed(false);
      }
      if (!options?.quiet) toast.success("License activated successfully");
      return null;
    } catch (error: unknown) {
      const friendly = getFriendlyLicenseError("activate", getErrorMessage(error));
      log.error("Failed to activate license");
      if (!options?.quiet) toast.error(friendly);
      return friendly;
    } finally {
      if (checkId === latestCheckStatusId.current) {
        setIsLoading(false);
      }
    }
  }, []);

  const deactivateLicense = useCallback(async () => {
    try {
      await invoke("deactivate_license");
      // Re-check status after deactivation
      await checkStatus();
      toast.success("License deactivated successfully");
    } catch (error: unknown) {
      const message = getErrorMessage(error, "Failed to deactivate license");
      log.error("Failed to deactivate license:", error);
      toast.error(message);
    }
  }, [checkStatus]);

  // Check license status on mount
  // The CLI shares the licence cache. When it changes it the backend checks
  // again and sends the result here; null means that check failed.
  useTauriEvent<LicenseStatus | null>("license-status-changed", (next) => {
    // A command still running finishes after this check (they queue on one
    // backend lock), so its result, applied later, stays the newest.
    if (next) {
      setStatus(next);
      setCheckFailed(false);
    } else {
      setCheckFailed(true);
    }
  });

  useEffect(() => {
    log.debug("LicenseProvider mounted, checking status...");
    void (async () => {
      await Promise.resolve();
      await checkStatus();
    })();
  }, [checkStatus]);

  const value = useMemo<LicenseContextValue>(
    () => ({
      status,
      isLoading,
      checkFailed,
      checkStatus,
      revalidateLicense,
      startTrial,
      restoreLicense,
      activateLicense,
      deactivateLicense,
      openPurchasePage,
    }),
    [
      status,
      isLoading,
      checkFailed,
      checkStatus,
      revalidateLicense,
      startTrial,
      restoreLicense,
      activateLicense,
      deactivateLicense,
    ],
  );

  return <LicenseContext.Provider value={value}>{children}</LicenseContext.Provider>;
}

export function useLicense() {
  const context = useContext(LicenseContext);
  if (!context) {
    throw new Error("useLicense must be used within a LicenseProvider");
  }
  return context;
}
