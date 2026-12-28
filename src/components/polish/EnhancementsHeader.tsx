import { PageHeader } from "@/components/settings/settings-ui";
import { Switch } from "@/components/settings/SettingsSwitch";

/** Polish page header with the single master on/off truth. */
export function EnhancementsHeader({
  enabled,
  disabled = false,
  onCheckedChange,
}: {
  enabled: boolean;
  disabled?: boolean;
  onCheckedChange: (enabled: boolean) => void;
}) {
  return (
    <PageHeader
      title="Polish"
      description="Turn rough dictation into clean, ready-to-send text."
      action={
        <div className="flex items-center gap-2 pt-1">
          <Switch aria-label="Polish" checked={enabled} disabled={disabled} onCheckedChange={onCheckedChange} />
        </div>
      }
    />
  );
}
