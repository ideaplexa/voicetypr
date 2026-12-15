import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { toast } from "sonner";
import { Button } from "@/components/settings/SettingsButton";
import { Input } from "@/components/ui/input";
import { scopeKey } from "@/lib/dictionary-validation";
import type { CustomWord, TermScope, VocabularyUsageEntry } from "@/types/writing";

export function useVocabularyUsage(words: CustomWord[]) {
  const [usage, setUsage] = useState(new Map<CustomWord, VocabularyUsageEntry>());
  const [revision, refresh] = useState(0);
  useEffect(() => {
    let active = true;
    if (words.length) {
      void invoke<VocabularyUsageEntry[]>("get_vocabulary_usage", { words })
        .then((rows) => {
          if (active && Array.isArray(rows)) setUsage(new Map(words.map((word, i) => [word, rows[i]])));
        })
        .catch(() => { if (active) setUsage(new Map()); });
    }
    return () => { active = false; };
  }, [words, revision]);
  useEffect(() => {
    const reload = () => refresh((n) => n + 1);
    window.addEventListener("focus", reload);
    return () => window.removeEventListener("focus", reload);
  }, []);
  const reset = async () => {
    try {
      await invoke("reset_vocabulary_usage");
      setUsage(new Map());
      refresh((n) => n + 1);
    } catch {
      toast.error("Couldn't reset vocabulary usage");
    }
  };
  return { usage, reset };
}

const selectClass = "h-9 max-w-48 rounded-md border border-border bg-background px-2 text-sm";
export function ScopeFilter({ words, value, onChange, reset }: {
  words: CustomWord[];
  value: string;
  onChange: (scope: string) => void;
  reset: () => Promise<void>;
}) {
  const apps = new Map<string, string>();
  for (const { scope } of words) {
    if (scope?.kind === "app") apps.set(scopeKey(scope), scope.app_name);
  }
  return <>
    <select aria-label="Filter by scope" className={selectClass} value={value} onChange={(e) => onChange(e.target.value)}>
      <option value="all">All scopes</option>
      <option value="global">Global</option>
      {[...apps].map(([key, name]) => <option key={key} value={key}>{name}</option>)}
    </select>
    <Button variant="ghost" disabled={!words.length} onClick={() => void reset()}>Reset usage</Button>
  </>;
}

export function WordBadges({ word, count }: { word: CustomWord; count?: number }) {
  return <span className="mt-1 flex flex-wrap gap-1 whitespace-normal text-[11px] font-normal text-muted-foreground">
    <span className="rounded bg-muted px-1.5 break-all">{word.scope?.kind === "app" ? word.scope.app_name : "Global"}</span>
    <span className="rounded bg-muted px-1.5 capitalize">{word.source ?? "manual"}</span>
    <span>{count === 1 ? "1 hit" : `${count ?? 0} hits`}</span>
  </span>;
}

export function ScopeFields({ word, onChange }: { word: CustomWord; onChange: (scope: TermScope) => void }) {
  return <>
    <label className="grid gap-1 text-xs">Scope
      <select className={selectClass} value={word.scope?.kind ?? "global"} onChange={(e) =>
        onChange(e.target.value === "app" ? { kind: "app", app_name: "" } : { kind: "global" })}>
        <option value="global">Global</option>
        <option value="app">Specific app</option>
      </select>
    </label>
    {word.scope?.kind === "app" && <label className="grid gap-1 text-xs">App name
      <Input value={word.scope.app_name} placeholder="Slack" onChange={(e) => onChange({ kind: "app", app_name: e.target.value })} />
    </label>}
  </>;
}
