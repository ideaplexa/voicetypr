"use client";
import { Button } from "@/components/ui/button";
import {
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
} from "@/components/ui/command";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { cn } from "@/lib/utils";
import { Check, ChevronsUpDown } from "lucide-react";
import * as React from "react";
import { languages, tinyAsrLanguages } from "@/components/languages";

interface LanguageSelectionProps {
  value: string;
  onValueChange: (value: string) => void;
  className?: string;
  englishOnly?: boolean;
  supportedLanguages?: readonly string[];
  priorityLanguages?: readonly string[];
  label?: string;
  disabled?: boolean;
  sameAsOptionLabel?: string;
  /** Adds Automatic as the first option under Your languages. */
  automatic?: boolean;
}

export function LanguageSelection({
  value,
  onValueChange,
  className,
  englishOnly = false,
  supportedLanguages,
  priorityLanguages,
  label = "Spoken language",
  disabled = false,
  sameAsOptionLabel,
  automatic = false,
}: LanguageSelectionProps) {
  const [open, setOpen] = React.useState(false);

  const displayed = React.useMemo(() => {
    if (englishOnly) {
      return languages.filter((l) => l.value === "en");
    }
    if (supportedLanguages) {
      return [...tinyAsrLanguages, ...languages].filter((l) => supportedLanguages.includes(l.value));
    }
    return languages;
  }, [englishOnly, supportedLanguages]);

  const selected = englishOnly
    ? "English"
    : value === "auto" && automatic
      ? "Automatic"
      : value === "same_as_transcript" && sameAsOptionLabel
        ? sameAsOptionLabel
        : ([...languages, ...tinyAsrLanguages].find((language) => language.value === value)?.label ?? "Select language");

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        render={
          <Button
            variant="outline"
            role="combobox"
            aria-label={`${label}: ${selected}`}
            aria-expanded={open}
            disabled={disabled || englishOnly}
            className={cn("w-48 justify-between", className)}
          />
        }
      >
        {selected}
        <ChevronsUpDown className="opacity-50" />
      </PopoverTrigger>
      <PopoverContent align={priorityLanguages ? "end" : "center"} className={cn("w-[200px] p-0", priorityLanguages && "w-[248px] rounded-[26px] p-1")}>
        <Command>
          <CommandInput placeholder="Search language..." className="h-9" />
          <CommandList>
            <CommandEmpty>No language found.</CommandEmpty>
            {sameAsOptionLabel ? (
              <CommandGroup>
                <CommandItem
                  value={sameAsOptionLabel}
                  onSelect={() => {
                    onValueChange("same_as_transcript");
                    setOpen(false);
                  }}
                >
                  {sameAsOptionLabel}
                  <Check aria-hidden className={cn("ml-auto", value === "same_as_transcript" ? "opacity-100" : "opacity-0")} />
                </CommandItem>
              </CommandGroup>
            ) : null}
            {(priorityLanguages ? [
              {
                heading: "Your languages",
                items: [
                  ...(automatic ? [{ value: "auto", label: "Automatic", hint: "Picks from the languages you speak." }] : []),
                  ...priorityLanguages.flatMap((code) => displayed.filter((language) => language.value === code)),
                ],
              },
              { heading: "All languages", items: displayed.filter((language) => !priorityLanguages.includes(language.value) && !(automatic && language.value === "auto")) },
            ] : [{ heading: undefined, items: automatic ? [{ value: "auto", label: "Automatic", hint: "Picks from the languages you speak." }, ...displayed.filter((language) => language.value !== "auto")] : displayed }]).filter(({ items }) => items.length).map(({ heading, items }) => (
            <CommandGroup key={heading ?? "languages"} heading={heading}>
              {items.map((language) => (
                <CommandItem
                  key={language.value}
                  // Use label for search instead of value so users can search by language name
                  value={language.label}
                  onSelect={() => {
                    // Pass the actual language code (value) when selected
                    onValueChange(language.value);
                    setOpen(false);
                  }}
                >
                  <span className="flex min-w-0 flex-col">
                    <span>{language.label}</span>
                    {"hint" in language && language.hint ? (
                      <span className="text-xs leading-[normal] text-muted-foreground">{language.hint}</span>
                    ) : null}
                  </span>
                  <Check aria-hidden
                    className={cn(
                      "ml-auto",
                      value === language.value ? "opacity-100" : "opacity-0",
                    )}
                  />
                </CommandItem>
              ))}
            </CommandGroup>
            ))}
          </CommandList>
        </Command>
      </PopoverContent>
    </Popover>
  );
}
