import { useDeferredValue, useEffect, useMemo, useRef, useState } from "react";
import { toast } from "sonner";
import { useVocabularyUsage, ScopeFilter, UsageMenu } from "@/components/settings/DictionaryScope";
import { Button } from "@/components/settings/SettingsButton";
import { Input } from "@/components/ui/input";
import { PageHeader, SettingsPage } from "@/components/settings/settings-ui";
import { DictionaryTabs } from "@/components/settings/DictionaryTabs";
import { DictionarySuggestions } from "@/components/settings/DictionarySuggestions";
import { useDictionarySuggestions } from "@/state/dictionarySuggestions";
import { useWritingSettings } from "@/state/writingSettings";
import type { CustomWord, Snippet, TextReplacementRule, VocabularyUsageEntry } from "@/types/writing";
import {
  scopeKey,
  dictionaryEntryError,
  dictionaryLanguageError,
  normalizeDictionaryLanguage,
  type DictionaryEntry,
  type DictionaryKind,
} from "@/lib/dictionary-validation";
import { Lightbulb, Pencil, Plus, Search, Trash2 } from "lucide-react";
import { CorrectionFields, SnippetFields, WordFields } from "@/components/sections/dictionary/DictionaryEntryFields";
import { dictionaryLanguageLabel, WordScopePill } from "@/components/sections/dictionary/dictionaryDisplay";
import { WordPackDisclosure } from "@/components/sections/dictionary/WordPackDisclosure";

type DictionaryTab = DictionaryKind;
type Editor = {
  id: number;
  kind: DictionaryTab;
  source: DictionaryEntry | null;
  sourceIndex: number;
  draft: DictionaryEntry;
  /** Save was tried, so problems are shown from now on. */
  submitted: boolean;
};
let nextEditorId = 0;
const entryIds = new WeakMap<DictionaryEntry, number>();
function entryId(entry: DictionaryEntry): number {
  let id = entryIds.get(entry);
  if (id === undefined) {
    id = ++nextEditorId;
    entryIds.set(entry, id);
  }
  return id;
}
const emptyCopy: Record<DictionaryTab, string> = {
  words: "No words yet — add names, brands and jargon so Voicetypr spells them right.",
  corrections: "No corrections yet — add a phrase and its exact replacement.",
  snippets: "No snippets yet — save text to insert with a spoken trigger.",
};
const columns: Record<DictionaryTab, string[]> = {
  words: ["Word", "Sounds like", "Language"],
  corrections: ["From", "To", "Language"],
  snippets: ["Trigger", "Expansion", "Language"],
};
const listKeys = {
  words: "custom_words",
  corrections: "replacements",
  snippets: "snippets",
} as const;

/** Puts a deleted entry back into the list as it is by then, unless it was added again. */
function restore(kind: DictionaryTab, item: DictionaryEntry, index: number) {
  const { settings, update } = useWritingSettings.getState();
  if (dictionaryEntryError(kind, item, settings, item)) {
    toast.error(`“${primaryText(kind, item)}” is already in your Dictionary.`);
    return;
  }
  const items: DictionaryEntry[] = [...settings[listKeys[kind]]];
  items.splice(index, 0, item);
  update({ [listKeys[kind]]: items });
}
const sectionTitles: Record<DictionaryTab, string> = {
  words: "Your words",
  corrections: "Corrections",
  snippets: "Snippets",
};

export function DictionarySection() {
  const settings = useWritingSettings((state) => state.settings);
  const loaded = useWritingSettings((state) => state.loaded);
  const load = useWritingSettings((state) => state.load);
  const update = useWritingSettings((state) => state.update);
  const [tab, setTab] = useState<DictionaryTab>("words");
  const [selectedScope, setScope] = useState("all");
  // Without an app or project word there is no filter to show, so nothing stays filtered.
  const scoped = settings.custom_words.filter((word) => word.scope && word.scope.kind !== "global");
  const scope = scoped.length === 0 ||
    (selectedScope !== "global" && selectedScope !== "all" && !scoped.some((word) => scopeKey(word.scope) === selectedScope))
    ? "all" : selectedScope;
  const { usage, reset } = useVocabularyUsage(settings.custom_words, tab === "words");
  const [search, setSearch] = useState("");
  const deferredSearch = useDeferredValue(search);
  const [showAll, setShowAll] = useState(false);
  const [editing, setEditing] = useState<Editor | null>(null);
  const formRef = useRef<HTMLFormElement>(null);
  const openerRef = useRef<HTMLElement | null>(null);
  const editorId = editing?.id;
  // The form opens below the list, so bring it into view with the first field ready;
  // closing hands focus back to the button that opened it, when it is still there.
  useEffect(() => {
    if (editorId === undefined) return;
    formRef.current?.scrollIntoView?.({ block: "nearest" });
    formRef.current?.querySelector("input")?.focus({ preventScroll: true });
    return () => {
      if (openerRef.current?.isConnected && !formRef.current?.isConnected) openerRef.current.focus();
    };
  }, [editorId]);
  const loadSuggestions = useDictionarySuggestions((state) => state.load);
  useEffect(() => {
    void load();
    void loadSuggestions();
  }, [load, loadSuggestions]);
  const list = (kind: DictionaryTab): DictionaryEntry[] =>
    kind === "words"
      ? settings.custom_words
      : kind === "corrections"
        ? settings.replacements
        : settings.snippets;
  const sourcePresent =
    !editing ||
    editing.source === null ||
    list(editing.kind)[editing.sourceIndex] === editing.source;
  const activeEditor = sourcePresent && editing?.kind === tab ? editing : null;
  const changeTab = (next: DictionaryTab) => {
    setTab(next);
    setSearch("");
    setShowAll(false);
    setEditing(null);
  };
  const newEditor = (kind: DictionaryTab, source: DictionaryEntry | null) => {
    const draft =
      source ??
      (kind === "words"
        ? { phrase: "", spoken_form: null, language: null, enabled: true }
        : kind === "corrections"
          ? { from: "", to: "", language: null, enabled: true }
          : { trigger: "", body: "", language: null, enabled: true, preserve_literal: true });
    openerRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setEditing({
      id: ++nextEditorId,
      kind,
      source,
      sourceIndex: source ? list(kind).indexOf(source) : -1,
      draft: { ...draft },
      submitted: false,
    });
  };
  const patchDraft = (patch: Partial<CustomWord & TextReplacementRule & Snippet>) => {
    setEditing((current) =>
      current ? { ...current, draft: { ...current.draft, ...patch } } : current,
    );
  };
  const add = (kind: DictionaryTab) => {
    changeTab(kind);
    newEditor(kind, null);
  };
  const updateList = (kind: DictionaryTab, items: DictionaryEntry[]) => {
    if (kind === "words") update({ custom_words: items as CustomWord[] });
    if (kind === "corrections") update({ replacements: items as TextReplacementRule[] });
    if (kind === "snippets") update({ snippets: items as Snippet[] });
  };
  const save = () => {
    if (!activeEditor) return;
    if (dictionaryEntryError(tab, activeEditor.draft, settings, activeEditor.source)) {
      setEditing({ ...activeEditor, submitted: true });
      return;
    }
    const existing = list(tab);
    if (activeEditor.source && existing[activeEditor.sourceIndex] !== activeEditor.source) {
      setEditing(null);
      return;
    }
    const draft = { ...activeEditor.draft, language: normalizeDictionaryLanguage(activeEditor.draft.language) };
    if ("phrase" in draft && draft.scope?.kind === "app") {
      draft.scope = { kind: "app", app_name: draft.scope.app_name.trim() };
    } else if ("phrase" in draft && draft.scope?.kind === "project") {
      draft.scope = { kind: "project", project_name: draft.scope.project_name.trim() };
    }
    if ("phrase" in draft && scope !== "all" && scopeKey(draft.scope) !== scope) setScope("all");
    if (!activeEditor.source) setShowAll(true);
    updateList(
      tab,
      activeEditor.source
        ? existing.map((item) => (item === activeEditor.source ? draft : item))
        : [...existing, draft],
    );
    setEditing(null);
  };
  const remove = (item: DictionaryEntry) => {
    const kind = tab;
    const index = list(kind).indexOf(item);
    updateList(
      kind,
      list(kind).filter((candidate) => candidate !== item),
    );
    if (editing?.source === item) setEditing(null);
    toast(`“${primaryText(kind, item)}” deleted`, {
      action: { label: "Undo", onClick: () => restore(kind, item, index) },
    });
  };
  const normalized = deferredSearch.trim().toLowerCase();
  const filtered = useMemo(() => {
    const rows =
      tab === "words"
        ? settings.custom_words.map((item, index) => ({
            item: item as DictionaryEntry,
            index,
            values: [
              item.phrase,
              item.spoken_form ?? "",
              item.language ?? "",
              dictionaryLanguageLabel(item.language),
              item.enabled ? "On" : "Off",
            ],
          }))
        : tab === "corrections"
          ? settings.replacements.map((item, index) => ({
              item: item as DictionaryEntry,
              index,
              values: [item.from, item.to, item.language ?? "", dictionaryLanguageLabel(item.language), item.enabled ? "On" : "Off"],
            }))
          : settings.snippets.map((item, index) => ({
              item: item as DictionaryEntry,
              index,
              values: [item.trigger, item.body, item.language ?? "", dictionaryLanguageLabel(item.language), item.enabled ? "On" : "Off"],
            }));
    return rows.filter((row) =>
      (scope === "all" || !("phrase" in row.item) || scopeKey(row.item.scope) === scope) &&
      row.values.some((value) => value.toLowerCase().includes(normalized)),
    );
  }, [scope, tab, normalized, settings.custom_words, settings.replacements, settings.snippets]);
  const collapseWords = tab === "words" && normalized.length === 0;
  const visibleRows = collapseWords && !showAll ? filtered.slice(0, 8) : filtered;
  const label = tab === "words" ? "word" : tab === "corrections" ? "correction" : "snippet";
  const error = activeEditor?.submitted
    ? dictionaryEntryError(tab, activeEditor.draft, settings, activeEditor.source)
    : null;
  const searchLabel = `Search ${tab}`;

  return (
    <SettingsPage wide className="gap-[18px]">
      <PageHeader
        title="Dictionary"
        description="Names and words Voicetypr should always get right."
        action={
          <>
            <div className="relative w-full sm:w-[220px]">
              <Search className="pointer-events-none absolute left-3 top-1/2 size-3.5 -translate-y-1/2 text-muted-foreground" />
              <Input
                aria-label={searchLabel}
                placeholder={searchLabel}
                value={search}
                onChange={(event) => {
                  setSearch(event.target.value);
                  setShowAll(false);
                  setEditing(null);
                }}
                className="h-10 rounded-[10px] bg-card pl-9 text-[12.5px]"
              />
            </div>
            <Button disabled={!loaded} className="h-10" onClick={() => add("words")}>
              <Plus className="size-4" /> Add word
            </Button>
          </>
        }
      />
      <DictionarySuggestions compact />
      <DictionaryTabs
        value={tab}
        onValueChange={changeTab}
        counts={{
          words: settings.custom_words.length,
          corrections: settings.replacements.length,
          snippets: settings.snippets.length,
        }}
        toolbar={
          <div className="flex flex-1 flex-wrap items-center justify-end gap-2.5">
            {tab === "words" && <ScopeFilter words={settings.custom_words} value={scope} onChange={(next) => { setScope(next); setShowAll(false); setEditing(null); }} />}
            {tab === "words" && [...usage.values()].some((entry) => (entry?.hit_count ?? 0) > 0) && <UsageMenu reset={reset} />}
            {tab !== "words" ? (
              <Button
                variant="outline"
                aria-label={tab === "corrections" ? "Add rule" : "Add saved text"}
                disabled={!loaded}
                onClick={() => add(tab)}
              >
                <Plus className="size-4" /> Add {label}
              </Button>
            ) : null}
          </div>
        }
      >
        <section
          aria-label={
            tab === "words" ? "Dictionary" : tab === "corrections" ? "Corrections" : "Snippets"
          }
          className="overflow-hidden rounded-[14px] border border-border bg-card shadow-2xs"
        >
          <div className="flex items-center gap-3 px-5 pt-4 pb-2">
            <h2 className="flex-1 text-[15px] font-semibold leading-[normal] text-foreground">
              {sectionTitles[tab]}
            </h2>
            {collapseWords && filtered.length > 8 ? (
              <button
                type="button"
                onClick={() => setShowAll((current) => !current)}
                className="rounded-[7px] text-[12.5px] font-medium text-sage hover:underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
              >
                {showAll ? "Show fewer" : `Show all ${filtered.length}`}
              </button>
            ) : null}
          </div>
          <div className="overflow-x-auto">
            <table className="w-full min-w-[650px] table-fixed text-left">
              <colgroup>
                <col className="w-[38%]" />
                <col />
                <col className="w-[128px]" />
                <col className="w-[92px]" />
              </colgroup>
              <thead className="border-b border-border text-[11px] font-semibold text-muted-foreground">
                <tr>
                  {columns[tab].map((column) => (
                    <th key={column} scope="col" className="px-5 py-[7px] font-semibold">
                      {column}
                    </th>
                  ))}
                  <th scope="col" className="px-3 py-[7px] font-semibold">
                    <span className="sr-only">Actions</span>
                  </th>
                </tr>
              </thead>
              <tbody>
                {visibleRows.map(({ item, index }) => (
                  <Row
                    key={`${tab}-${entryId(item)}`}
                    kind={tab}
                    item={item}
                    index={index}
                    usage={usage}
                    languageWarning={!!dictionaryLanguageError(item.language)}
                    editing={activeEditor?.source === item}
                    onEdit={() =>
                      activeEditor?.source === item ? setEditing(null) : newEditor(tab, item)
                    }
                    onDelete={() => remove(item)}
                  />
                ))}
              </tbody>
            </table>
          </div>
          {filtered.length === 0 ? (
            <div className="px-5 py-10 text-center text-sm text-muted-foreground">
              {normalized ? `No ${tab} match “${deferredSearch}”.` : tab === "words" && scope !== "all" ? "No words in this scope." : emptyCopy[tab]}
            </div>
          ) : null}
          {activeEditor ? (
            <form
              key={activeEditor.id}
              ref={formRef}
              aria-label={activeEditor.source ? `Edit ${label}` : `New ${label}`}
              noValidate
              className="border-t border-border bg-muted/40 p-4"
              onSubmit={(event) => {
                event.preventDefault();
                save();
              }}
            >
              {tab === "words" ? (
                <WordFields
                  item={activeEditor.draft as CustomWord}
                  index={0}
                  showErrors={activeEditor.submitted}
                  onChange={(_, patch) => patchDraft(patch)}
                />
              ) : null}
              {tab === "corrections" ? (
                <CorrectionFields
                  item={activeEditor.draft as TextReplacementRule}
                  index={0}
                  showErrors={activeEditor.submitted}
                  onChange={(_, patch) => patchDraft(patch)}
                />
              ) : null}
              {tab === "snippets" ? (
                <SnippetFields
                  item={activeEditor.draft as Snippet}
                  index={0}
                  showErrors={activeEditor.submitted}
                  onChange={(_, patch) => patchDraft(patch)}
                />
              ) : null}
              {error ? (
                <p role="alert" className="mt-2 text-xs text-destructive">
                  {error}
                </p>
              ) : null}
              <div className="mt-3 flex gap-2">
                <Button type="submit" size="sm">
                  Save
                </Button>
                <Button type="button" size="sm" variant="outline" onClick={() => setEditing(null)}>
                  Cancel
                </Button>
              </div>
            </form>
          ) : null}
        </section>
        {tab === "words" ? (
          <WordPackDisclosure settings={settings} loaded={loaded} update={update} />
        ) : null}
        <div className="mt-3 flex items-start gap-2 rounded-[10px] bg-sage-bg px-[14px] py-[10px] text-[12.5px] text-foreground">
          <Lightbulb className="mt-0.5 size-4 shrink-0 text-sage" aria-hidden="true" />
          {tab === "words"
            ? "Voicetypr fixes these spellings after you speak. Some engines also listen for them."
            : tab === "corrections"
              ? "Corrections apply exact replacements after transcription, with or without Polish."
              : "Say “insert” followed by a snippet trigger to add saved text."}
        </div>
      </DictionaryTabs>
    </SettingsPage>
  );
}

function primaryText(kind: DictionaryTab, item: DictionaryEntry): string {
  if (kind === "words") return (item as CustomWord).phrase;
  if (kind === "corrections") return (item as TextReplacementRule).from;
  return (item as Snippet).trigger;
}

function secondaryText(kind: DictionaryTab, item: DictionaryEntry): string {
  if (kind === "words") return (item as CustomWord).spoken_form ?? "";
  if (kind === "corrections") return (item as TextReplacementRule).to;
  return (item as Snippet).body;
}

function Row({
  kind,
  item,
  index,
  usage,
  languageWarning,
  editing,
  onEdit,
  onDelete,
}: {
  kind: DictionaryTab;
  item: DictionaryEntry;
  index: number;
  usage: Map<CustomWord, VocabularyUsageEntry>;
  languageWarning: boolean;
  editing: boolean;
  onEdit: () => void;
  onDelete: () => void;
}) {
  const primary = primaryText(kind, item);
  const secondary = secondaryText(kind, item);
  const name = primary || `row ${index + 1}`;
  const hits = kind === "words" && "phrase" in item ? usage.get(item)?.hit_count : undefined;
  return (
    <tr className="group/row border-t border-border first:border-t-0 hover:bg-muted/45">
      <td className="truncate px-5 py-[10px] text-[13.5px] leading-[normal] font-medium text-foreground" title={primary} aria-label={primary || "—"}>
        <span className="flex min-w-0 items-center gap-2">
          <span className="truncate">{primary || "—"}</span>
          {kind === "words" && "phrase" in item ? <WordScopePill word={item} /> : null}
          {!item.enabled ? (
            <span className="rounded-full bg-muted px-[7px] py-[2px] text-[11px] font-medium text-muted-foreground">Off</span>
          ) : null}
        </span>
        {hits ? <span className="mt-0.5 block text-[11px] font-normal text-muted-foreground">{hits === 1 ? "Used once" : `Used ${hits} times`}</span> : null}
      </td>
      <td className="truncate px-5 py-[10px] text-[13.5px] text-muted-foreground" title={secondary}>
        {secondary || "—"}
      </td>
      <td className="truncate px-5 py-[10px] text-[12.5px] text-muted-foreground" title={item.language ?? "Any"}>
        {dictionaryLanguageLabel(item.language)}
        {languageWarning ? (
          <span role="status" className="block whitespace-normal text-xs text-destructive">
            Voicetypr doesn’t support this language. Edit to change it.
          </span>
        ) : null}
      </td>
      <td className="px-2 py-1.5">
        <div className="flex items-center justify-end opacity-100 transition-opacity sm:opacity-0 sm:group-hover/row:opacity-100 sm:group-focus-within/row:opacity-100">
          <Button
            size="icon-sm"
            variant="ghost"
            className="bg-card shadow-2xs"
            aria-label={`Edit ${name}`}
            aria-expanded={editing}
            onClick={onEdit}
          >
            <Pencil className="size-3.5" />
          </Button>
          <Button
            size="icon-sm"
            variant="ghost"
            aria-label={`Delete ${name}`}
            onClick={onDelete}
          >
            <Trash2 className="size-3.5" />
          </Button>
        </div>
      </td>
    </tr>
  );
}
