import { useEffect, useId, useMemo, useState } from "react";
import { useVocabularyUsage, WordBadges, ScopeFields, ScopeFilter } from "@/components/settings/DictionaryScope";
import { Button } from "@/components/settings/SettingsButton";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { Switch } from "@/components/settings/SettingsSwitch";
import { PageHeader, SettingsPage } from "@/components/settings/settings-ui";
import { SectionIntro } from "@/components/discovery/SectionIntro";
import { DictionaryTabs } from "@/components/settings/DictionaryTabs";
import { DictionarySuggestions } from "@/components/settings/DictionarySuggestions";
import { IndustryPacks } from "@/components/settings/IndustryPacks";
import { useDictionarySuggestions } from "@/state/dictionarySuggestions";
import { useWritingSettings } from "@/state/writingSettings";
import type { CustomWord, Snippet, TextReplacementRule } from "@/types/writing";
import {
  scopeKey,
  dictionaryEntryError,
  dictionaryLanguageError,
  normalizeDictionaryLanguage,
  type DictionaryEntry,
  type DictionaryKind,
} from "@/lib/dictionary-validation";
import { Lightbulb, Pencil, Plus, Search, Trash2 } from "lucide-react";

type DictionaryTab = DictionaryKind;
type Editor = {
  id: number;
  kind: DictionaryTab;
  source: DictionaryEntry | null;
  sourceIndex: number;
  draft: DictionaryEntry;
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
  words: ["Word", "Sounds like", "Language", "Status"],
  corrections: ["From", "To", "Language", "Status"],
  snippets: ["Trigger", "Expansion", "Language", "Status"],
};

export function DictionarySection() {
  const settings = useWritingSettings((state) => state.settings);
  const loaded = useWritingSettings((state) => state.loaded);
  const load = useWritingSettings((state) => state.load);
  const update = useWritingSettings((state) => state.update);
  const [tab, setTab] = useState<DictionaryTab>("words");
  const [selectedScope, setScope] = useState("all");
  const scope = (selectedScope.startsWith("app:") || selectedScope.startsWith("project:")) &&
    !settings.custom_words.some((word) => scopeKey(word.scope) === selectedScope)
    ? "all" : selectedScope;
  const { usage, reset } = useVocabularyUsage(settings.custom_words);
  const [search, setSearch] = useState("");
  const [editing, setEditing] = useState<Editor | null>(null);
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
    setEditing({
      id: ++nextEditorId,
      kind,
      source,
      sourceIndex: source ? list(kind).indexOf(source) : -1,
      draft: { ...draft },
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
    if (
      !activeEditor ||
      dictionaryEntryError(tab, activeEditor.draft, settings, activeEditor.source)
    )
      return;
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
    updateList(
      tab,
      activeEditor.source
        ? existing.map((item) => (item === activeEditor.source ? draft : item))
        : [...existing, draft],
    );
    setEditing(null);
  };
  const remove = (item: DictionaryEntry) => {
    updateList(
      tab,
      list(tab).filter((candidate) => candidate !== item),
    );
    if (editing?.source === item) setEditing(null);
  };
  const normalized = search.trim().toLocaleLowerCase();
  const filtered = useMemo(() => {
    const rows =
      tab === "words"
        ? settings.custom_words.map((item, index) => ({
            item,
            index,
            values: [
              item.phrase,
              item.spoken_form ?? "",
              item.language ?? "",
              item.enabled ? "On" : "Off",
            ],
          }))
        : tab === "corrections"
          ? settings.replacements.map((item, index) => ({
              item,
              index,
              values: [item.from, item.to, item.language ?? "", item.enabled ? "On" : "Off"],
            }))
          : settings.snippets.map((item, index) => ({
              item,
              index,
              values: [item.trigger, item.body, item.language ?? "", item.enabled ? "On" : "Off"],
            }));
    return rows.filter((row) =>
      (scope === "all" || !("phrase" in row.item) || scopeKey(row.item.scope) === scope) &&
      row.values.some((value) => value.toLocaleLowerCase().includes(normalized)),
    );
  }, [scope, tab, normalized, settings.custom_words, settings.replacements, settings.snippets]);
  const label = tab === "words" ? "word" : tab === "corrections" ? "correction" : "snippet";
  const error = activeEditor
    ? dictionaryEntryError(tab, activeEditor.draft, settings, activeEditor.source)
    : null;

  return (
    <SettingsPage wide className="gap-[18px]">
      <PageHeader
        title="Dictionary"
        description="Teach Voicetypr your names and words. Works with every engine, with or without Polish."
        action={
          <Button disabled={!loaded} onClick={() => add("words")}>
            <Plus className="size-4" /> Add word
          </Button>
        }
      />
      <SectionIntro art="suggestion" line="Fix a word in History and it shows up here as a suggestion." />
      <DictionarySuggestions />
      <IndustryPacks settings={settings} loaded={loaded} update={update} />
      <DictionaryTabs
        value={tab}
        onValueChange={changeTab}
        counts={{
          words: settings.custom_words.length,
          corrections: settings.replacements.length,
          snippets: settings.snippets.length,
        }}
        toolbar={
          <div className="flex flex-1 flex-wrap items-center gap-2.5">
            <div className="relative min-w-40 flex-1 sm:max-w-64">
              <Search className="pointer-events-none absolute left-3 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
              <Input
                aria-label={`Search ${tab}`}
                placeholder={`Search ${tab}`}
                value={search}
                onChange={(event) => {
                  setSearch(event.target.value);
                  setEditing(null);
                }}
                className="pl-9"
              />
            </div>
            {tab === "words" && <ScopeFilter words={settings.custom_words} value={scope} onChange={(next) => { setScope(next); setEditing(null); }} reset={reset} />}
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
          className="overflow-hidden rounded-[14px] border border-border bg-card"
        >
          <div className="overflow-x-auto">
            <table className="w-full min-w-[650px] table-fixed text-left">
              <thead className="bg-muted text-[11px] uppercase tracking-wide text-muted-foreground">
                <tr>
                  {columns[tab].map((column) => (
                    <th key={column} scope="col" className="px-4 py-[9px] font-medium">
                      {column}
                    </th>
                  ))}
                  <th scope="col" className="w-24 px-4 py-[9px] font-medium">
                    Actions
                  </th>
                </tr>
              </thead>
              <tbody>
                {filtered.map(({ item, index, values }) => (
                  <Row
                    key={`${tab}-${entryId(item)}`}
                    index={index}
                    values={values}
                    badges={"phrase" in item ? <WordBadges word={item} count={usage.get(item)?.hit_count} /> : null}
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
              {normalized ? `No ${tab} match “${search}”.` : tab === "words" && scope !== "all" ? "No words in this scope." : emptyCopy[tab]}
            </div>
          ) : null}
          {activeEditor ? (
            <div key={activeEditor.id} className="border-t border-border bg-muted/40 p-4">
              {tab === "words" ? (
                <WordFields
                  item={activeEditor.draft as CustomWord}
                  index={0}
                  onChange={(_, patch) => patchDraft(patch)}
                />
              ) : null}
              {tab === "corrections" ? (
                <CorrectionFields
                  item={activeEditor.draft as TextReplacementRule}
                  index={0}
                  onChange={(_, patch) => patchDraft(patch)}
                />
              ) : null}
              {tab === "snippets" ? (
                <SnippetFields
                  item={activeEditor.draft as Snippet}
                  index={0}
                  onChange={(_, patch) => patchDraft(patch)}
                />
              ) : null}
              {error ? (
                <p role="alert" className="mt-2 text-xs text-muted-foreground">
                  {error}
                </p>
              ) : null}
              <div className="mt-3 flex gap-2">
                <Button size="sm" disabled={!!error} onClick={save}>
                  Save
                </Button>
                <Button size="sm" variant="outline" onClick={() => setEditing(null)}>
                  Cancel
                </Button>
              </div>
            </div>
          ) : null}
        </section>
        <div className="mt-3 flex items-start gap-2 rounded-[10px] bg-sage-bg px-[14px] py-[10px] text-[12.5px] text-foreground">
          <Lightbulb className="mt-0.5 size-4 shrink-0 text-sage" aria-hidden="true" />
          {tab === "words"
            ? "Words correct spelling after transcription. Supported engines can also use them while recognizing speech."
            : tab === "corrections"
              ? "Corrections apply exact replacements after transcription, with or without Polish."
              : "Say “insert” followed by a snippet trigger to add saved text."}
        </div>
      </DictionaryTabs>
    </SettingsPage>
  );
}

function Row({
  index,
  values,
  badges,
  languageWarning,
  editing,
  onEdit,
  onDelete,
}: {
  index: number;
  values: string[];
  badges: React.ReactNode;
  languageWarning: boolean;
  editing: boolean;
  onEdit: () => void;
  onDelete: () => void;
}) {
  return (
    <tr className="border-t border-border first:border-t-0">
      {values.map((value, column) => (
        <td
          key={column}
          className={`truncate px-4 py-[11px] ${column === 0 ? "text-[13px] leading-[normal] font-medium text-foreground" : "text-xs text-muted-foreground"}`}
          title={value}
          aria-label={column === 0 && badges ? value : undefined}
          aria-describedby={column === 0 && badges ? `word-details-${index}` : undefined}
        >
          {value || "—"}
          {column === 0 && badges && <span id={`word-details-${index}`}>{badges}</span>}
          {column === 2 && languageWarning ? (
            <span role="status" className="block whitespace-normal text-xs text-destructive">
              Unsupported language scope; preserved.
            </span>
          ) : null}
        </td>
      ))}
      <td className="px-2 py-1.5">
        <div className="flex items-center">
          <Button
            size="icon-sm"
            variant="ghost"
            aria-label={`Edit row ${index + 1}`}
            aria-expanded={editing}
            onClick={onEdit}
          >
            <Pencil className="size-3.5" />
          </Button>
          <Button
            size="icon-sm"
            variant="ghost"
            aria-label={`Delete row ${index + 1}`}
            onClick={onDelete}
          >
            <Trash2 className="size-3.5" />
          </Button>
        </div>
      </td>
    </tr>
  );
}

function FieldInput({
  label,
  value,
  onChange,
  placeholder,
  error,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  error?: string | null;
}) {
  const id = useId();
  return (
    <div className="min-w-0 flex-1 text-xs text-muted-foreground">
      <label htmlFor={id}>{label}</label>
      <Input
        id={id}
        aria-invalid={!!error}
        aria-describedby={error ? `${id}-error` : undefined}
        className="mt-1 bg-card text-sm"
        value={value}
        placeholder={placeholder}
        onChange={(event) => onChange(event.target.value)}
      />
      {error ? <p id={`${id}-error`} className="mt-1 text-xs text-destructive">{error}</p> : null}
    </div>
  );
}
function EnabledField({
  checked,
  onChange,
}: {
  checked: boolean;
  onChange: (value: boolean) => void;
}) {
  return (
    <label className="flex items-center gap-2 self-end py-2 text-xs text-muted-foreground">
      Enabled <Switch checked={checked} onCheckedChange={onChange} />
    </label>
  );
}
function WordFields({
  item,
  index,
  onChange,
}: {
  item: CustomWord;
  index: number;
  onChange: (index: number, patch: Partial<CustomWord>) => void;
}) {
  return (
    <div className="flex flex-wrap items-end gap-3">
      <FieldInput
        label="Canonical"
        value={item.phrase}
        placeholder="Canonical phrase"
        onChange={(phrase) => onChange(index, { phrase })}
      />
      <ScopeFields word={item} onChange={(scope) => onChange(index, { scope })} />
      <FieldInput
        label="Spoken"
        value={item.spoken_form ?? ""}
        placeholder="Spoken form (optional)"
        onChange={(spoken_form) => onChange(index, { spoken_form: spoken_form || null })}
      />
      <FieldInput
        label="Language"
        error={dictionaryLanguageError(item.language)}
        value={item.language ?? ""}
        placeholder="Language code (optional, e.g. en)"
        onChange={(language) => onChange(index, { language: language || null })}
      />
      <EnabledField checked={item.enabled} onChange={(enabled) => onChange(index, { enabled })} />
    </div>
  );
}
function CorrectionFields({
  item,
  index,
  onChange,
}: {
  item: TextReplacementRule;
  index: number;
  onChange: (index: number, patch: Partial<TextReplacementRule>) => void;
}) {
  return (
    <div className="flex flex-wrap items-end gap-3">
      <FieldInput
        label="Match"
        value={item.from}
        placeholder="Text to match"
        onChange={(from) => onChange(index, { from })}
      />
      <FieldInput
        label="Replace"
        value={item.to}
        placeholder="Replacement text"
        onChange={(to) => onChange(index, { to })}
      />
      <FieldInput
        label="Language"
        error={dictionaryLanguageError(item.language)}
        value={item.language ?? ""}
        placeholder="Language code (optional, e.g. en)"
        onChange={(language) => onChange(index, { language: language || null })}
      />
      <EnabledField checked={item.enabled} onChange={(enabled) => onChange(index, { enabled })} />
    </div>
  );
}
function SnippetFields({
  item,
  index,
  onChange,
}: {
  item: Snippet;
  index: number;
  onChange: (index: number, patch: Partial<Snippet>) => void;
}) {
  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-end gap-3">
        <FieldInput
          label="Insert"
          value={item.trigger.replace(/^insert\s+/i, "")}
          placeholder="my signature"
          onChange={(value) =>
            onChange(index, { trigger: value.trimStart() ? `insert ${value.trimStart()}` : "" })
          }
        />
        <label className="min-w-0 flex-[2] text-xs text-muted-foreground">
          Text to insert
          <Textarea
            className="mt-1 min-h-20 bg-card text-sm"
            value={item.body}
            placeholder="Saved text"
            onChange={(event) => onChange(index, { body: event.target.value })}
          />
        </label>
        <FieldInput
          label="Language"
          error={dictionaryLanguageError(item.language)}
          value={item.language ?? ""}
          placeholder="Language code (optional, e.g. en)"
          onChange={(language) => onChange(index, { language: language || null })}
        />
      </div>
      <div className="flex gap-4">
        <EnabledField checked={item.enabled} onChange={(enabled) => onChange(index, { enabled })} />
        <label className="flex items-center gap-2 text-xs text-muted-foreground">
          Keep text exact{" "}
          <Switch
            checked={item.preserve_literal}
            onCheckedChange={(preserve_literal) => onChange(index, { preserve_literal })}
          />
        </label>
      </div>
    </div>
  );
}
