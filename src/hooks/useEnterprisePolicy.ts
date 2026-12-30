import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useTauriEvent } from "@/hooks/useTauriEvent";
import { createLogger } from "@/lib/logger";
import type { EnterprisePolicySummary } from "@/types";

const log = createLogger("enterprise-policy");

const UNMANAGED: EnterprisePolicySummary = {
  managed: false,
  local_only: false,
  local_only_enforced: false,
  disable_cloud_stt: false,
  disable_cloud_polish: false,
  disable_sync: false,
  disable_telemetry: false,
  disable_auto_update: false,
  disable_network_sharing: false,
  offline_license: false,
};

/** Why a blocked control is off, in the user's words. */
export function blockedNotice(policy: EnterprisePolicySummary): string {
  return policy.local_only ? "Off in Local-only" : "Set by your organization.";
}

/**
 * The restrictions in force now. Display only: the backend refuses blocked work
 * itself, so a failed or missing read (preview builds) shows nothing blocked.
 */
export function useEnterprisePolicy() {
  const [policy, setPolicy] = useState<EnterprisePolicySummary>(UNMANAGED);
  const [loaded, setLoaded] = useState(false);
  const latest = useRef(0);
  const refresh = useCallback(async () => {
    const read = ++latest.current;
    try {
      const next = await invoke<EnterprisePolicySummary | null>("get_enterprise_policy");
      if (next && read === latest.current) setPolicy(next);
    } catch (error) {
      log.warn("Failed to read the organization policy:", error);
    } finally {
      if (read === latest.current) setLoaded(true);
    }
  }, []);
  useEffect(() => {
    void (async () => {
      await Promise.resolve();
      await refresh();
    })();
  }, [refresh]);
  useTauriEvent("settings-changed", refresh);
  return { policy, loaded, refresh };
}
