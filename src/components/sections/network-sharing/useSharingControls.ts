import { invoke } from "@tauri-apps/api/core";
import { useRef, type Dispatch, type SetStateAction } from "react";
import { toast } from "sonner";
import { createLogger } from "@/lib/logger";
import { MAX_SHARING_PORT, MIN_SHARING_PORT, parseSharingPort } from "./sharingUtils";
import type { SharingStatus } from "./types";
import type { AppSettings } from "@/types";

const log = createLogger("network");

interface SharingControlsInput {
  status: SharingStatus;
  setStatus: Dispatch<SetStateAction<SharingStatus>>;
  port: string;
  setPort: (port: string) => void;
  password: string;
  setPassword: (password: string) => void;
  setShowPassword: (show: boolean) => void;
  savedPort: string;
  setSavedPort: (port: string) => void;
  savedPassword: string;
  setSavedPassword: (password: string) => void;
  setLoading: (loading: boolean) => void;
  setSavingPort: (saving: boolean) => void;
  setSavingPassword: (saving: boolean) => void;
  setSavingModelControl: (saving: boolean) => void;
  setSavingRemotePaste: (saving: boolean) => void;
  fetchStatus: () => Promise<void>;
  fetchFirewallStatus: () => Promise<void>;
  updateSettings: (partial: Partial<AppSettings>) => Promise<void>;
}

export function useSharingControls({
  status,
  setStatus,
  port,
  setPort,
  password,
  setPassword,
  setShowPassword,
  savedPort,
  setSavedPort,
  savedPassword,
  setSavedPassword,
  setLoading,
  setSavingPort,
  setSavingPassword,
  setSavingModelControl,
  setSavingRemotePaste,
  fetchStatus,
  fetchFirewallStatus,
  updateSettings,
}: SharingControlsInput) {
  // State updates land on the next render; these block a second restart at once.
  const savingPortRef = useRef(false);
  const savingPasswordRef = useRef(false);

  const handleToggleModelControl = async (checked: boolean) => {
    setSavingModelControl(true);
    try {
      await invoke("update_remote_model_control_enabled", { enabled: checked });
      setStatus((current) => ({ ...current, allow_model_control: checked }));
      toast.success(
        checked ? "Host model changes enabled for trusted devices" : "Host model changes disabled",
      );
    } catch (error) {
      log.error("Failed to update remote model control setting:", error);
      toast.error("Failed to update remote model control setting");
      await fetchStatus();
    } finally {
      setSavingModelControl(false);
    }
  };

  const handleToggleRemotePaste = async (checked: boolean) => {
    setSavingRemotePaste(true);
    try {
      await invoke("update_remote_paste_enabled", { enabled: checked });
      setStatus((current) => ({ ...current, allow_remote_paste: checked }));
      toast.success(
        checked ? "Paste at cursor enabled for trusted devices" : "Paste at cursor disabled",
      );
    } catch (error) {
      log.error("Failed to update remote paste setting:", error);
      toast.error("Failed to update paste at cursor setting");
      await fetchStatus();
    } finally {
      setSavingRemotePaste(false);
    }
  };

  /**
   * `startPassword` is a new password to start with; without one, the password
   * draft or the saved password applies. True when the change went through.
   */
  const handleToggleSharing = async (checked: boolean, startPassword = password): Promise<boolean> => {
    setLoading(true);
    try {
      if (checked) {
        const validatedPort = parseSharingPort(port);
        if (!validatedPort) {
          toast.error(`Enter a valid port between ${MIN_SHARING_PORT} and ${MAX_SHARING_PORT}`);
          return false;
        }

        await invoke("start_sharing", {
          port: validatedPort,
          password: startPassword || null,
          preservePassword: !startPassword,
          serverName: null, // Use hostname
        });
        toast.success("Remote transcription enabled");
        fetchFirewallStatus();
      } else {
        await invoke("stop_sharing");
        toast.success("Remote transcription disabled");
      }
      setPassword("");
      setShowPassword(false);
      await fetchStatus();
      return true;
    } catch (error) {
      log.error("Failed to toggle sharing:", error);
      const errorMessage = error instanceof Error ? error.message : String(error);
      toast.error(errorMessage || "Failed to toggle remote transcription");
      await fetchStatus();
      return false;
    } finally {
      setLoading(false);
    }
  };

  const restorePreviousSharing = async (): Promise<boolean> => {
    const previousPort = parseSharingPort(savedPort);
    if (!previousPort) return false;

    await invoke("start_sharing", {
      port: previousPort,
      password: savedPassword || null,
      preservePassword: !savedPassword,
      serverName: null,
    });
    return true;
  };

  const handleSavePort = async () => {
    if (!status.enabled || savingPortRef.current || savingPasswordRef.current) return;

    const validatedPort = parseSharingPort(port);
    if (!validatedPort) {
      toast.error(`Enter a valid port between ${MIN_SHARING_PORT} and ${MAX_SHARING_PORT}`);
      return;
    }

    savingPortRef.current = true;
    setSavingPort(true);
    try {
      await invoke("stop_sharing");
      await invoke("start_sharing", {
        port: validatedPort,
        password: null,
        preservePassword: true,
        serverName: null,
      });
      setSavedPort(port);
      await updateSettings({ sharing_port: validatedPort });
      await fetchStatus();
      toast.success(`Port changed to ${port}`);
    } catch (error) {
      log.error("Failed to update port:", error);
      setPort(savedPort);
      try {
        await restorePreviousSharing();
        toast.error("Failed to update port; sharing restored");
      } catch (restoreError) {
        log.error("Failed to restore sharing after port change:", restoreError);
        toast.error("Failed to update port and could not restore sharing");
      }
      await fetchStatus();
    } finally {
      savingPortRef.current = false;
      setSavingPort(false);
    }
  };

  /** False when the draft was not saved, so the editor stays open. */
  const handleSavePassword = async (): Promise<boolean> => {
    // Nothing to restart yet: the draft applies when sharing is turned on.
    if (!status.enabled) return true;
    if (savingPasswordRef.current || savingPortRef.current) return false;

    const validatedPort = parseSharingPort(savedPort);
    if (!validatedPort) {
      toast.error(`Enter a valid port between ${MIN_SHARING_PORT} and ${MAX_SHARING_PORT}`);
      return false;
    }

    let disabledModelControl = false;
    let disabledRemotePaste = false;

    savingPasswordRef.current = true;
    setSavingPassword(true);
    try {
      if (!password && status.allow_model_control) {
        await invoke("update_remote_model_control_enabled", { enabled: false });
        disabledModelControl = true;
      }
      if (!password && status.allow_remote_paste) {
        await invoke("update_remote_paste_enabled", { enabled: false });
        disabledRemotePaste = true;
      }
      await invoke("stop_sharing");
      await invoke("start_sharing", {
        port: validatedPort,
        password: password || null,
        preservePassword: false,
        serverName: null,
      });
      if (disabledModelControl) {
        setStatus((current) => ({ ...current, allow_model_control: false }));
      }
      if (disabledRemotePaste) {
        setStatus((current) => ({ ...current, allow_remote_paste: false }));
      }
      setPassword("");
      setSavedPassword("");
      await fetchStatus();
      toast.success(password ? "Password updated" : "Password removed");
      return true;
    } catch (error) {
      log.error("Failed to update password:", error);
      setPassword(savedPassword);
      try {
        await restorePreviousSharing();
      } catch (restoreError) {
        log.error("Failed to restore sharing after password change:", restoreError);
        toast.error("Failed to update password and could not restore sharing");
        await fetchStatus();
        return false;
      }

      if (disabledModelControl) {
        try {
          await invoke("update_remote_model_control_enabled", { enabled: true });
          setStatus((current) => ({ ...current, allow_model_control: true }));
        } catch (restoreModelControlError) {
          log.error("Failed to restore remote model control:", restoreModelControlError);
          toast.error("Failed to update password; sharing restored without remote host changes");
          await fetchStatus();
          return false;
        }
      }
      if (disabledRemotePaste) {
        try {
          await invoke("update_remote_paste_enabled", { enabled: true });
          setStatus((current) => ({ ...current, allow_remote_paste: true }));
        } catch (restoreRemotePasteError) {
          log.error("Failed to restore remote paste setting:", restoreRemotePasteError);
          toast.error("Failed to update password; sharing restored without remote host changes");
          await fetchStatus();
          return false;
        }
      }

      toast.error("Failed to update password; sharing restored");
      await fetchStatus();
      return false;
    } finally {
      savingPasswordRef.current = false;
      setSavingPassword(false);
    }
  };

  const copyAddress = (ip: string) => {
    // Extract just the IP from "192.168.1.1 (eth0)" format
    const justIp = ip.split(" ")[0];
    const address = `${justIp}:${savedPort}`;
    return copyText(address, "Address");
  };

  const copyText = async (text: string, what: "Address" | "Password") => {
    try {
      await navigator.clipboard.writeText(text);
      toast.success(`${what} copied to clipboard`);
    } catch {
      toast.error(`Couldn't copy the ${what.toLowerCase()}. Try again.`);
    }
  };

  return {
    handleToggleModelControl,
    handleToggleRemotePaste,
    handleToggleSharing,
    handleSavePort,
    handleSavePassword,
    copyAddress,
    copyPassword: (value: string) => copyText(value, "Password"),
  };
}
