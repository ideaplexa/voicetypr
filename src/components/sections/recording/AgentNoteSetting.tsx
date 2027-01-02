import { Plus, X } from "lucide-react";
import { useState } from "react";
import { AppBrandIcon } from "@/components/icons/BrandMarks";
import { AppOrSitePicker } from "@/components/polish/AppOrSitePicker";
import { Segmented, SettingRow } from "@/components/settings/settings-ui";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/settings/SettingsSwitch";
import {
  agentNoteLine,
  normalizeAppOrSiteTarget,
  type AgentNote,
  type AgentNoteFrequency,
} from "@/types/writing";

/** Optional short prefix that can precede text dictated into AI apps or sites. */
export function AgentNoteSetting({
  value,
  disabled,
  onChange,
}: {
  value: AgentNote;
  disabled?: boolean;
  onChange: (patch: { agent_note: AgentNote }) => void;
}) {
  const [draftTarget, setDraftTarget] = useState("");
  const update = (patch: Partial<AgentNote>) => onChange({ agent_note: { ...value, ...patch } });
  const targets = value.targets ?? [];

  const addTarget = (raw: string) => {
    const clean = normalizeAppOrSiteTarget(raw);
    if (!clean || targets.some((target) => target.toLowerCase() === clean.toLowerCase()) || targets.length >= 50) {
      return;
    }
    update({ targets: [...targets, clean] });
    setDraftTarget("");
  };

  return (
    <div className="border-t border-border py-3 first:border-t-0">
      <SettingRow
        title="Dictation prefix for AI apps"
        description="Adds a short prefix when dictating into AI apps so they know it came from voice and handle speech quirks better."
        control={
          <Switch
            aria-label="Dictation prefix for AI apps"
            checked={value.enabled}
            disabled={disabled}
            onCheckedChange={(enabled) => update({ enabled })}
          />
        }
      />
      {value.enabled ? (
        <div className="mt-3 space-y-3">
          <Input
            aria-label="Dictation prefix for AI apps text"
            value={value.line}
            disabled={disabled}
            className="max-w-[440px]"
            onChange={(event) => update({ line: event.target.value })}
            onBlur={(event) => {
              const line = agentNoteLine(event.target.value);
              if (line !== event.target.value) update({ line });
            }}
          />
          <div className="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
            <span className="text-xs font-medium text-muted-foreground">Frequency</span>
            <Segmented
              label="Dictation prefix frequency"
              value={value.frequency}
              onValueChange={(frequency) => update({ frequency: frequency as AgentNoteFrequency })}
              options={[
                { value: "once_per_session", label: "Once per session (30m)", disabled },
                { value: "every_dictation", label: "Every dictation", disabled },
              ]}
            />
          </div>
          <div className="flex items-center justify-between gap-3">
            <div className="min-w-0">
              <span className="text-xs font-medium text-muted-foreground">Built-in AI apps & sites</span>
              <p className="text-[11px] text-muted-foreground">ChatGPT, Claude, terminal agents, t3.chat, and similar destinations.</p>
            </div>
            <Switch
              aria-label="Use built-in AI apps and sites"
              checked={value.use_default_ai_apps}
              disabled={disabled}
              onCheckedChange={(use_default_ai_apps) => update({ use_default_ai_apps })}
            />
          </div>
          <div className="space-y-2">
            <div>
              <span className="text-xs font-medium text-muted-foreground">Specific apps or websites</span>
              <p className="text-[11px] text-muted-foreground">Pick an app or site, or paste a URL such as https://linear.app/team.</p>
            </div>
            {targets.length > 0 ? (
              <div className="flex flex-wrap gap-1.5" aria-label="Dictation prefix targets">
                {targets.map((target) => (
                  <span
                    key={target}
                    className="inline-flex items-center gap-1.5 rounded-full border border-border bg-muted/40 py-1 pl-1 pr-1.5 text-xs text-foreground"
                  >
                    <AppBrandIcon appName={target} size={4} />
                    <span className="max-w-44 truncate">{target}</span>
                    <button
                      type="button"
                      aria-label={`Remove ${target}`}
                      disabled={disabled}
                      className="rounded-full p-0.5 text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
                      onClick={() => update({ targets: targets.filter((candidate) => candidate !== target) })}
                    >
                      <X className="size-3" aria-hidden />
                    </button>
                  </span>
                ))}
              </div>
            ) : null}
            <div className="flex items-center gap-1.5">
              <AppOrSitePicker
                ariaLabel="Add app for the dictation prefix"
                value={draftTarget}
                disabled={disabled}
                placeholder="App or website"
                className="min-w-0 flex-1"
                onChange={setDraftTarget}
                onCommit={addTarget}
              />
              <Button
                type="button"
                variant="outline"
                size="icon-sm"
                aria-label="Add app for the dictation prefix"
                disabled={disabled || !normalizeAppOrSiteTarget(draftTarget)}
                onClick={() => addTarget(draftTarget)}
              >
                <Plus className="size-3.5" aria-hidden />
              </Button>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
}
