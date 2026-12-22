import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Switch } from "@/components/settings/SettingsSwitch";
import { SettingRow, SettingsCard } from "@/components/settings/settings-ui";
import { createLogger } from "@/lib/logger";
import type { DictionaryPack, WritingSettings } from "@/types/writing";

const log = createLogger("dictionary-packs");

function languageLabel(language: string): string {
  return language === "universal" ? "All languages" : language.toUpperCase();
}

export function IndustryPacks({
  settings,
  loaded,
  update,
  embedded = false,
}: {
  settings: WritingSettings;
  loaded: boolean;
  update: (patch: Partial<WritingSettings>) => void;
  embedded?: boolean;
}) {
  const [packs, setPacks] = useState<DictionaryPack[] | null>(null);

  useEffect(() => {
    let cancelled = false;
    invoke<DictionaryPack[]>("list_dictionary_packs")
      .then((available) => {
        if (!cancelled) setPacks(available ?? []);
      })
      .catch((error: unknown) => {
        log.error("Failed to load dictionary packs:", error);
        if (!cancelled) setPacks([]);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  if (!packs || packs.length === 0) return null;

  const toggle = (pack: DictionaryPack, enabled: boolean) => {
    const without = settings.enabled_dictionary_packs.filter((id) => id !== pack.id);
    update({
      enabled_dictionary_packs: enabled ? [...without, pack.id] : without,
    });
  };

  const rows = packs.map((pack) => {
    const enabled = settings.enabled_dictionary_packs.includes(pack.id);
    return (
      <SettingRow
        key={pack.id}
        title={
          <span className="flex flex-wrap items-center gap-x-2 gap-y-1">
            <span>{pack.name}</span>
            {pack.languages.map((language) => (
              <span
                key={language}
                className="rounded-full bg-muted px-[7px] py-[2px] text-[10px] leading-[normal] font-semibold tracking-[0.3px] text-muted-foreground"
              >
                {languageLabel(language)}
              </span>
            ))}
            <span className="text-[11px] font-normal text-muted-foreground">
              {pack.term_count} terms
            </span>
          </span>
        }
        description={pack.description}
        control={
          <Switch
            aria-label={`${enabled ? "Disable" : "Enable"} ${pack.name}`}
            checked={enabled}
            disabled={!loaded}
            onCheckedChange={(checked) => toggle(pack, checked)}
          />
        }
      />
    );
  });

  if (embedded) {
    return (
      <div className="px-5 pb-2">
        <p className="pt-3 text-xs leading-[normal] text-muted-foreground">
          Built-in word lists stored on this device. Your words and corrections always take priority.
        </p>
        {rows}
      </div>
    );
  }

  return (
    <SettingsCard
      compact
      title="Industry packs"
      description="Built-in word lists stored on this device. Your words and corrections always take priority."
    >
      {rows}
    </SettingsCard>
  );
}
