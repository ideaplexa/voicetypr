import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { toast } from "sonner";
import { Button } from "@/components/settings/SettingsButton";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { MoreHorizontal } from "lucide-react";
import { Input } from "@/components/ui/input";
import { scopeKey } from "@/lib/dictionary-validation";
import type { CustomWord, TermScope, VocabularyUsageEntry } from "@/types/writing";

/** Usage is read only while its list is on screen in a visible window. */
export function useVocabularyUsage(words: CustomWord[], shown = true) {
  const [usage, setUsage] = useState(new Map<CustomWord, VocabularyUsageEntry>());
  const [revision, refresh] = useState(0);
  useEffect(() => {
    let active = true;
    if (words.length && shown && !document.hidden) {
      void invoke<VocabularyUsageEntry[]>("get_vocabulary_usage", { words })
        .then((rows) => {
          if (active && Array.isArray(rows)) setUsage(new Map(words.map((word, i) => [word, rows[i]])));
        })
        .catch(() => { if (active) setUsage(new Map()); });
    }
    return () => { active = false; };
  }, [words, shown, revision]);
  useEffect(() => {
    if (!shown) return;
    const reload = () => refresh((n) => n + 1);
    window.addEventListener("focus", reload);
    return () => window.removeEventListener("focus", reload);
  }, [shown]);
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
export function ScopeFilter({ words, value, onChange }: {
  words: CustomWord[];
  value: string;
  onChange: (scope: string) => void;
}) {
  const apps = new Map<string, string>();
  const projects = new Map<string, string>();
  for (const { scope } of words) {
    if (scope?.kind === "app") apps.set(scopeKey(scope), scope.app_name);
    if (scope?.kind === "project") projects.set(scopeKey(scope), scope.project_name);
  }
  if (apps.size === 0 && projects.size === 0) return null;
  return (
    <select aria-label="Filter by scope" className={selectClass} value={value} onChange={(e) => onChange(e.target.value)}>
      <option value="all">All words</option>
      <option value="global">Works everywhere</option>
      {apps.size > 0 && (
        <optgroup label="Apps">
          {[...apps].map(([key, name]) => <option key={key} value={key}>{name}</option>)}
        </optgroup>
      )}
      {projects.size > 0 && (
        <optgroup label="Projects">
          {[...projects].map(([key, name]) => <option key={key} value={key}>Project: {name}</option>)}
        </optgroup>
      )}
    </select>
  );
}

export function UsageMenu({ reset }: { reset: () => Promise<void> }) {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={<Button variant="ghost" size="icon-sm" aria-label="Word actions" />}
      >
        <MoreHorizontal className="size-4" />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end">
        <DropdownMenuItem onClick={() => void reset()}>Reset usage</DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

export function WordBadges({ word, count }: { word: CustomWord; count?: number }) {
  const scopeLabel =
    word.scope?.kind === "app"
      ? word.scope.app_name
      : word.scope?.kind === "project"
        ? `Project: ${word.scope.project_name}`
        : "Works everywhere";
  return <span className="mt-1 flex flex-wrap gap-1 whitespace-normal text-[11px] font-normal text-muted-foreground">
    <span className="rounded bg-muted px-1.5 break-all">{scopeLabel}</span>
    <span className="rounded bg-muted px-1.5 capitalize">{word.source ?? "manual"}</span>
    <span>{count === 1 ? "Used once" : `Used ${count ?? 0} times`}</span>
  </span>;
}

export function ScopeFields({ word, onChange }: { word: CustomWord; onChange: (scope: TermScope) => void }) {
  const [picking, setPicking] = useState(false);
  const kind = word.scope?.kind ?? "global";
  if (kind === "global" && !picking)
    return <div className="flex items-center gap-1 text-xs text-muted-foreground">
      <span>Works everywhere</span>
      <Button type="button" size="sm" variant="ghost" onClick={() => setPicking(true)}>
        Only in one app or project…
      </Button>
    </div>;
  return <>
    <label className="grid gap-1 text-xs">Where it works
      <select className={selectClass} value={kind} onChange={(e) => {
        const next = e.target.value;
        onChange(
          next === "app"
            ? { kind: "app", app_name: "" }
            : next === "project"
              ? { kind: "project", project_name: "" }
              : { kind: "global" },
        );
      }}>
        <option value="global">Works everywhere</option>
        <option value="app">Only in one app</option>
        <option value="project">Only in one project</option>
      </select>
    </label>
    {word.scope?.kind === "app" && <label className="grid gap-1 text-xs">App name
      <Input value={word.scope.app_name} placeholder="Slack" onChange={(e) => onChange({ kind: "app", app_name: e.target.value })} />
    </label>}
    {word.scope?.kind === "project" && <label className="grid gap-1 text-xs">Project name
      <Input value={word.scope.project_name} placeholder="voicetypr" onChange={(e) => onChange({ kind: "project", project_name: e.target.value })} />
    </label>}
  </>;
}
