import { ChevronDown, Plus, Trash2 } from "lucide-react";
import { useState } from "react";
import { AppBrandIcon } from "@/components/icons/BrandMarks";
import { AppOrSitePicker } from "@/components/polish/AppOrSitePicker";
import { Segmented } from "@/components/settings/settings-ui";
import { Button } from "@/components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { cn } from "@/lib/utils";
import type { EnhancementPreset } from "@/types/ai";
import { normalizeDomainTarget, type AppFormattingRule, type WritingSettings } from "@/types/writing";

export const APP_RULE_PRESET_LABELS: Record<EnhancementPreset, string> = {
  PersonalDictation: "Original words",
  CleanDictation: "Clean",
  Writing: "Writing",
  Notes: "Notes",
  Message: "Message",
  Code: "Code",
};

const AUTOMATIC = "automatic";
const AUTOMATIC_LABEL = "Automatic (match app)";

function emptyRule(): AppFormattingRule {
  return {
    app_name: "",
    preset: "CleanDictation",
    style_mode: AUTOMATIC,
    enabled: true,
    press_enter: false,
    delivery_mode: "text",
  };
}

function RuleTargetPicker({
  index,
  value,
  disabled,
  onCommit,
}: {
  index: number;
  value: string;
  disabled?: boolean;
  onCommit: (value: string) => void;
}) {
  const [draft, setDraft] = useState(value);
  return (
    <AppOrSitePicker
      ariaLabel={`App or website ${index + 1}`}
      value={draft}
      disabled={disabled}
      placeholder="App or website"
      className="min-w-0 flex-1"
      onChange={setDraft}
      onCommit={(target) => {
        setDraft(target);
        onCommit(target);
      }}
    />
  );
}

/** Compact progressive disclosure for per-app delivery and style overrides. */
export function AppRulesCard({
  rules,
  disabled,
  onWritingSettingsChange,
  modeAvailable,
}: {
  rules: AppFormattingRule[];
  disabled?: boolean;
  onWritingSettingsChange: (patch: Partial<WritingSettings>) => void;
  modeAvailable: (preset: EnhancementPreset) => boolean;
}) {
  const [expandedIndex, setExpandedIndex] = useState<number | null>(null);

  const updateRule = (index: number, patch: Partial<AppFormattingRule>) => {
    onWritingSettingsChange({
      app_formatting_rules: rules.map((rule, candidate) =>
        candidate === index ? { ...rule, ...patch } : rule,
      ),
    });
  };

  const commitTarget = (index: number, app_name: string) => {
    if (rules[index]?.app_name === app_name) return;
    const isWebsite = normalizeDomainTarget(app_name) !== null;
    onWritingSettingsChange({
      app_formatting_rules: rules.map((rule, candidate) =>
        candidate === index
          ? { ...rule, app_name, delivery_mode: isWebsite ? "text" : rule.delivery_mode }
          : rule,
      ),
    });
  };

  const addRule = () => {
    setExpandedIndex(rules.length);
    onWritingSettingsChange({ app_formatting_rules: [...rules, emptyRule()] });
  };

  return (
    <section className="overflow-hidden rounded-[14px] border border-border bg-card">
      <div className="flex items-center gap-3 px-4 py-3 sm:px-5">
        <div className="min-w-0 flex-1">
          <h2 className="text-[13.5px] font-semibold text-foreground">App rules</h2>
          <p className="mt-0.5 text-xs text-muted-foreground">
            Use a different style or send a voice clip in specific apps or websites.
          </p>
        </div>
        <Button type="button" size="sm" variant="ghost" aria-label="Add app rule" disabled={disabled} onClick={addRule}>
          <Plus className="size-3.5" /> Add app rule
        </Button>
      </div>
      {rules.length === 0 ? (
        <button
          type="button"
          disabled={disabled}
          onClick={addRule}
          className="flex w-full items-center gap-3 border-t border-border px-4 py-3 text-left text-[13px] text-muted-foreground transition-colors hover:bg-muted/40 disabled:opacity-50 sm:px-5"
        >
          <Plus className="size-3.5" /> Add an app rule
        </button>
      ) : (
        rules.map((rule, index) => {
          const open = expandedIndex === index;
          const appLabel = rule.app_name.trim() || "New app";
          const isWebsite = normalizeDomainTarget(rule.app_name) !== null;
          const deliveryMode = isWebsite ? "text" : rule.delivery_mode;
          const automatic = rule.style_mode === AUTOMATIC;
          const styleLabel = deliveryMode === "audio_clip"
            ? "Audio clip"
            : automatic ? "Automatic" : APP_RULE_PRESET_LABELS[rule.preset];
          return (
            <div key={index} className="border-t border-border">
              <button
                type="button"
                aria-expanded={open}
                aria-label={`${appLabel} · ${styleLabel}${rule.enabled ? "" : " · Paused"}`}
                disabled={disabled}
                onClick={() => setExpandedIndex(open ? null : index)}
                className="flex w-full items-center gap-3 px-4 py-2.5 text-left transition-colors hover:bg-muted/40 disabled:opacity-50 sm:px-5"
              >
                <AppBrandIcon appName={rule.app_name} />
                <span className="min-w-0 flex-1 truncate text-[13px] text-foreground">
                  <span className="font-medium">{appLabel}</span>
                  <span className="text-muted-foreground"> · {styleLabel}{rule.enabled ? "" : " · Paused"}</span>
                </span>
                <ChevronDown className={cn("size-4 text-muted-foreground transition-transform", open && "rotate-180")} aria-hidden />
              </button>
              {open ? (
                <div className="space-y-3 border-t border-border/70 bg-muted/20 px-4 py-3 sm:px-5">
                  <div className="flex flex-col gap-3 sm:flex-row sm:items-center">
                    <RuleTargetPicker
                      key={`${index}:${rule.app_name}`}
                      index={index}
                      value={rule.app_name}
                      disabled={disabled}
                      onCommit={(app_name) => commitTarget(index, app_name)}
                    />
                    <div className="flex items-center gap-2">
                      <Switch
                        aria-label={`Enable ${appLabel} style`}
                        checked={rule.enabled}
                        disabled={disabled}
                        onCheckedChange={(enabled) => updateRule(index, { enabled })}
                      />
                      <Button
                        type="button"
                        variant="ghost"
                        size="icon-sm"
                        aria-label={`Delete ${appLabel} style`}
                        disabled={disabled}
                        onClick={() => {
                          setExpandedIndex(null);
                          onWritingSettingsChange({
                            app_formatting_rules: rules.filter((_, candidate) => candidate !== index),
                          });
                        }}
                      >
                        <Trash2 className="size-3.5" />
                      </Button>
                    </div>
                  </div>
                  {deliveryMode === "text" ? (
                    <div className="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
                      <span className="text-xs font-medium text-muted-foreground">Style</span>
                      <Select
                        value={automatic ? AUTOMATIC : rule.preset}
                        onValueChange={(value) => updateRule(
                          index,
                          value === AUTOMATIC
                            ? { style_mode: AUTOMATIC, preset: "CleanDictation" }
                            : { style_mode: "custom", preset: value as EnhancementPreset },
                        )}
                      >
                        <SelectTrigger size="sm" aria-label={`Style for ${appLabel}`} disabled={disabled} className="w-full sm:w-52">
                          <SelectValue>{automatic ? AUTOMATIC_LABEL : APP_RULE_PRESET_LABELS[rule.preset]}</SelectValue>
                        </SelectTrigger>
                        <SelectContent>
                          <SelectItem value={AUTOMATIC}>{AUTOMATIC_LABEL}</SelectItem>
                          {(Object.keys(APP_RULE_PRESET_LABELS) as EnhancementPreset[]).map((preset) => (
                            <SelectItem key={preset} value={preset} disabled={!modeAvailable(preset)}>
                              {APP_RULE_PRESET_LABELS[preset]}
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                    </div>
                  ) : (
                    <p className="text-xs text-muted-foreground">Skips transcription and pastes your voice clip.</p>
                  )}
                  <div className="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
                    <span className="text-xs font-medium text-muted-foreground">Delivery</span>
                    <Segmented
                      label={`Delivery for ${appLabel}`}
                      value={deliveryMode}
                      onValueChange={(value) => updateRule(index, { delivery_mode: value as AppFormattingRule["delivery_mode"] })}
                      options={[
                        { value: "text", label: "Dictate text", disabled },
                        { value: "audio_clip", label: "Send audio clip", disabled: disabled || isWebsite },
                      ]}
                    />
                  </div>
                  {isWebsite ? <p className="text-xs text-muted-foreground">Voice clips apply to desktop apps.</p> : null}
                  <div className="flex items-center justify-between gap-3">
                    <span className="text-xs font-medium text-muted-foreground">Press Enter after pasting</span>
                    <Switch
                      aria-label={`Press Enter after pasting in ${appLabel}`}
                      checked={rule.press_enter}
                      disabled={disabled}
                      onCheckedChange={(press_enter) => updateRule(index, { press_enter })}
                    />
                  </div>
                </div>
              ) : null}
            </div>
          );
        })
      )}
    </section>
  );
}
