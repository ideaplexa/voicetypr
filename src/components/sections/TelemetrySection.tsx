import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { Switch } from "@/components/settings/SettingsSwitch";
import { toast } from "sonner";
import { SettingsPaneCard, SettingsPaneRow } from "@/components/settings/settings-ui";
import { TELEMETRY_COPY, WhatsShared } from "@/components/WhatsShared";
import { blockedNotice, useEnterprisePolicy } from "@/hooks/useEnterprisePolicy";
interface Status { enabled: boolean; available: boolean }
export function TelemetrySection({ bare = false }: { bare?: boolean } = {}) {
  const [status, setStatus] = useState<Status | null>(null);
  const [pending, setPending] = useState(false);
  const { policy } = useEnterprisePolicy();
  const blocked = policy.disable_telemetry;
  const notice = !blocked ? null : policy.local_only_enforced ? "Set by your organization." : blockedNotice(policy);
  useEffect(() => {
    let cancelled = false;
    void invoke<Status>("get_telemetry_status").then(value => { if (!cancelled) setStatus(value); }).catch(() => toast.error("Could not read privacy settings."));
    return () => { cancelled = true; };
  }, []);
  const update = async (enabled: boolean) => {
    setPending(true);
    try {
      const result = await invoke<Status>("set_telemetry_consent", { enabled });
      setStatus(result);
      toast.success(result.enabled ? "Anonymous sharing turned on." : "Anonymous sharing turned off.");
    } catch {
      const current = await invoke<Status>("get_telemetry_status").catch(() => null);
      if (current) setStatus(current);
      toast.error(!enabled && current?.enabled === false
        ? "Sharing is off for this session. Could not save that choice for next time."
        : "Could not save privacy settings.");
    }
    finally { setPending(false); }
  };
  const row = <SettingsPaneRow title="Share anonymous crash reports and usage numbers" description={notice ?? (bare ? <>Never your words, audio or app content. <WhatsShared /></> : TELEMETRY_COPY)} control={
      <Switch checked={!blocked && (status?.enabled ?? true)} disabled={blocked || pending || status === null} onCheckedChange={update} aria-label="Share anonymous crash reports and usage numbers" />
    } />;
  if (bare) return row;
  return <SettingsPaneCard title="Anonymous sharing">
    {row}
    <WhatsShared />
  </SettingsPaneCard>;
}
