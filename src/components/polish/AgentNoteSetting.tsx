import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { SettingRow } from "@/components/settings/settings-ui";
import { agentNoteLine, type AgentNote } from "@/types/writing";

/** Optional disclosure-only note that can precede text dictated into AI apps. */
export function AgentNoteSetting({
  value,
  disabled,
  onChange,
}: {
  value: AgentNote;
  disabled?: boolean;
  onChange: (patch: { agent_note: AgentNote }) => void;
}) {
  return (
    <div className="border-t border-border py-3 first:border-t-0">
      <SettingRow
        title="AI-app note"
        description="Add one honest line when dictating into an AI app."
        control={
          <Switch
            aria-label="AI-app note"
            checked={value.enabled}
            disabled={disabled}
            onCheckedChange={(enabled) => onChange({ agent_note: { ...value, enabled } })}
          />
        }
      />
      {value.enabled ? (
        <Input
          aria-label="AI-app note text"
          value={value.line}
          disabled={disabled}
          className="mt-2 max-w-[440px]"
          onChange={(event) => onChange({ agent_note: { ...value, line: event.target.value } })}
          onBlur={(event) => {
            const line = agentNoteLine(event.target.value);
            if (line !== event.target.value) onChange({ agent_note: { ...value, line } });
          }}
        />
      ) : null}
    </div>
  );
}
