import { SettingRow } from "@/components/settings/settings-ui";
import { Switch } from "@/components/settings/SettingsSwitch";

export function KeepWordsSetting({ checked, onCheckedChange, disabled }: {
  checked: boolean;
  onCheckedChange: (checked: boolean) => void;
  disabled?: boolean;
}) {
  return <SettingRow title="Keep my words" htmlFor="polish-keep-words"
    description="Only fix punctuation, fillers and stutters — never reword."
    control={<Switch id="polish-keep-words" aria-label="Keep my words" checked={checked} onCheckedChange={onCheckedChange} disabled={disabled} />} />;
}
