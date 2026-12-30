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
import { ChevronsUpDown } from "lucide-react";
import { useState } from "react";
import { languages } from "./languages";

interface SpokenLanguagesSelectionProps {
  /** Codes, the dictation language first. */
  value: readonly string[];
  /** The dictation language; it stays ticked because you dictate in it. */
  locked: string;
  onValueChange: (value: string[]) => void;
  className?: string;
  disabled?: boolean;
  saving?: boolean;
}

const nameOf = (code: string) => languages.find((entry) => entry.value === code)?.label ?? code;

/** Every language the user speaks; the dictation language can't be unticked. */
export function SpokenLanguagesSelection({
  value,
  locked,
  onValueChange,
  className,
  disabled,
  saving,
}: SpokenLanguagesSelectionProps) {
  const [open, setOpen] = useState(false);
  // The dictation language has its own control, so the summary names only the others.
  const summary = value.filter((code) => code !== locked).map(nameOf).join(", ") || "None";

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        render={
          <Button
            variant="outline"
            role="combobox"
            aria-label={`Other languages I speak: ${summary}`}
            aria-expanded={open}
            disabled={disabled}
            className={cn("min-w-[100px] max-w-64 justify-between rounded-[10px] bg-muted/40", className)}
          />
        }
      >
        <span className="truncate">{summary}</span>
        <ChevronsUpDown className="opacity-50" />
      </PopoverTrigger>
      <PopoverContent align="end" className="w-[248px] rounded-[26px] p-1" aria-busy={saving}>
        <Command>
          <CommandInput placeholder="Search languages..." className="h-9" />
          <CommandList>
            <CommandEmpty>No language found.</CommandEmpty>
            {[
              { heading: "Ticked", items: value.flatMap((code) => languages.filter((language) => language.value === code)) },
              { heading: "All languages", items: languages.filter((language) => !value.includes(language.value)) },
            ].map(({ heading, items }) => (
            <CommandGroup key={heading} heading={heading}>
              {items.map((language) => {
                const ticked = value.includes(language.value);
                return (
                  <CommandItem
                    key={language.value}
                    value={language.label}
                    disabled={saving || language.value === locked}
                    data-checked={ticked}
                    className="data-[disabled=true]:opacity-100"
                    onSelect={() =>
                      onValueChange(
                        ticked
                          ? value.filter((code) => code !== language.value)
                          : [...value, language.value],
                      )
                    }
                  >
                    {language.label}
                    {ticked ? <span className="sr-only">, ticked</span> : null}
                  </CommandItem>
                );
              })}
            </CommandGroup>
            ))}
          </CommandList>
        </Command>
      </PopoverContent>
    </Popover>
  );
}
