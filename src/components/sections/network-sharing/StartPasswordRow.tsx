import { Copy } from "lucide-react";
import { SettingsPaneRow } from "@/components/settings/settings-ui";
import { Button } from "@/components/settings/SettingsButton";
import { Switch } from "@/components/settings/SettingsSwitch";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

interface StartPasswordRowProps {
  password: string;
  noPassword: boolean;
  disabled: boolean;
  onPasswordChange: (value: string) => void;
  onNoPasswordChange: (value: boolean) => void;
  onCopy: () => void;
}

/** The password sharing will start with, in plain sight before anything is shared. */
export function StartPasswordRow({
  password,
  noPassword,
  disabled,
  onPasswordChange,
  onNoPasswordChange,
  onCopy,
}: StartPasswordRowProps) {
  return (
    <>
      {noPassword ? null : (
        <SettingsPaneRow
          title={<Label htmlFor="sharing-start-password">Password</Label>}
          description="Type this on the other computer to connect. You can choose your own."
          control={
            <div className="flex items-center gap-2">
              <Input
                id="sharing-start-password"
                value={password}
                onChange={(event) => onPasswordChange(event.target.value)}
                disabled={disabled}
                autoComplete="off"
                spellCheck={false}
                className="h-9 w-40 font-mono"
              />
              <Button
                variant="outline"
                size="sm"
                aria-label="Copy password"
                disabled={!password}
                onClick={onCopy}
              >
                <Copy className="size-3.5" />
                Copy
              </Button>
            </div>
          }
        />
      )}
      <SettingsPaneRow
        title={<Label htmlFor="sharing-no-password">No password</Label>}
        description="Anyone who can reach this computer on your network could use it."
        control={
          <Switch
            id="sharing-no-password"
            checked={noPassword}
            onCheckedChange={(checked) => onNoPasswordChange(checked)}
            disabled={disabled}
          />
        }
      />
    </>
  );
}
