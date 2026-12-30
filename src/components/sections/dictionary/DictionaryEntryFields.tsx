import { useId, useState } from "react";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { Switch } from "@/components/settings/SettingsSwitch";
import { ScopeFields } from "@/components/settings/DictionaryScope";
import { languages } from "@/components/languages";
import { dictionaryLanguageError } from "@/lib/dictionary-validation";
import type { CustomWord, Snippet, TextReplacementRule } from "@/types/writing";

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
    <div className="min-w-36 flex-1 text-xs text-muted-foreground">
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

function LanguageField({
  value,
  showErrors,
  onChange,
}: {
  value: string | null | undefined;
  showErrors: boolean;
  onChange: (value: string | null) => void;
}) {
  const id = useId();
  const customId = `${id}-custom`;
  const error = showErrors ? dictionaryLanguageError(value) : null;
  const known = !value || languages.some((language) => language.value === value);
  const [pickedCustom, setPickedCustom] = useState(Boolean(value && !known));
  const custom = pickedCustom || Boolean(value && !known);
  return (
    <div className="min-w-44 flex-1 text-xs text-muted-foreground">
      <label htmlFor={id}>Language</label>
      <select
        id={id}
        aria-invalid={!!error}
        aria-describedby={error ? `${id}-error` : undefined}
        className="mt-1 h-9 w-full rounded-md border border-border bg-card px-2 text-sm text-foreground"
        value={custom ? "custom" : value ?? ""}
        onChange={(event) => {
          if (event.target.value === "custom") {
            setPickedCustom(true);
            return;
          }
          setPickedCustom(false);
          onChange(event.target.value || null);
        }}
      >
        <option value="">Any language</option>
        {languages.map((language) => (
          <option key={language.value} value={language.value}>{language.label}</option>
        ))}
        <option value="custom">Custom or region…</option>
      </select>
      {custom ? (
        <Input
          id={customId}
          aria-label="Custom language"
          aria-invalid={!!error}
          aria-describedby={error ? `${id}-error` : undefined}
          className="mt-2 bg-card text-sm"
          value={value ?? ""}
          placeholder="Language code (e.g. de-AT)"
          onChange={(event) => onChange(event.target.value || null)}
        />
      ) : null}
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

export function WordFields({
  item,
  index,
  showErrors,
  onChange,
}: {
  item: CustomWord;
  index: number;
  /** After a failed Save; nothing is marked wrong while it is still being typed. */
  showErrors: boolean;
  onChange: (index: number, patch: Partial<CustomWord>) => void;
}) {
  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-end gap-3">
        <FieldInput
          label="Word"
          value={item.phrase}
          placeholder="Word or phrase"
          onChange={(phrase) => onChange(index, { phrase })}
        />
        <FieldInput
          label="Sounds like"
          value={item.spoken_form ?? ""}
          placeholder="How you say it (optional)"
          onChange={(spoken_form) => onChange(index, { spoken_form: spoken_form || null })}
        />
        <LanguageField showErrors={showErrors} value={item.language} onChange={(language) => onChange(index, { language })} />
        <EnabledField checked={item.enabled} onChange={(enabled) => onChange(index, { enabled })} />
      </div>
      <div className="flex flex-wrap items-end gap-3">
        <ScopeFields word={item} onChange={(scope) => onChange(index, { scope })} />
      </div>
    </div>
  );
}

export function CorrectionFields({
  item,
  index,
  showErrors,
  onChange,
}: {
  item: TextReplacementRule;
  index: number;
  /** After a failed Save; nothing is marked wrong while it is still being typed. */
  showErrors: boolean;
  onChange: (index: number, patch: Partial<TextReplacementRule>) => void;
}) {
  return (
    <div className="flex flex-wrap items-end gap-3">
      <FieldInput
        label="From"
        value={item.from}
        placeholder="What Voicetypr writes"
        onChange={(from) => onChange(index, { from })}
      />
      <FieldInput
        label="To"
        value={item.to}
        placeholder="What you want instead"
        onChange={(to) => onChange(index, { to })}
      />
      <LanguageField showErrors={showErrors} value={item.language} onChange={(language) => onChange(index, { language })} />
      <EnabledField checked={item.enabled} onChange={(enabled) => onChange(index, { enabled })} />
    </div>
  );
}

export function SnippetFields({
  item,
  index,
  showErrors,
  onChange,
}: {
  item: Snippet;
  index: number;
  /** After a failed Save; nothing is marked wrong while it is still being typed. */
  showErrors: boolean;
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
        <LanguageField showErrors={showErrors} value={item.language} onChange={(language) => onChange(index, { language })} />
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
