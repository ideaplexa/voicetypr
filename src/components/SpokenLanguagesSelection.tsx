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
import { useState } from "react";
import { languages } from "./languages";

interface SpokenLanguagesSelectionProps {
  /** Codes, the dictation language first. */
  value: readonly string[];
  /** The dictation language; it stays ticked because you dictate in it. */
  locked: string;
  onValueChange: (value: string[]) => void;
  className?: string;
}

const nameOf = (code: string) => languages.find((entry) => entry.value === code)?.label ?? code;

/** Every language the user speaks; the dictation language can't be unticked. */
export function SpokenLanguagesSelection({
  value,
  locked,
  onValueChange,
  className,
}: SpokenLanguagesSelectionProps) {
  const [open, setOpen] = useState(false);
  // Ticked languages first, ordered once per opening so rows don't jump while ticking.
  const [listed, setListed] = useState(languages);
  const onOpenChange = (next: boolean) => {
    if (next) {
      setListed([
        ...languages.filter((language) => value.includes(language.value)),
        ...languages.filter((language) => !value.includes(language.value)),
      ]);
    }
    setOpen(next);
  };
  const summary =
    value.length <= 2 ? value.map(nameOf).join(", ") : `${nameOf(value[0])} and ${value.length - 1} more`;

  return (
    <Popover open={open} onOpenChange={onOpenChange}>
      <PopoverTrigger
        render={
          <Button
            variant="outline"
            role="combobox"
            aria-label={`Languages you speak: ${value.map(nameOf).join(", ")}`}
            aria-expanded={open}
            className={cn("w-48 justify-between", className)}
          />
        }
      >
        {summary}
        <ChevronsUpDown className="opacity-50" />
      </PopoverTrigger>
      <PopoverContent className="w-[220px] p-0">
        <Command>
          <CommandInput placeholder="Search language..." className="h-9" />
          <CommandList>
            <CommandEmpty>No language found.</CommandEmpty>
            <CommandGroup>
              {listed.map((language) => {
                const ticked = value.includes(language.value);
                return (
                  <CommandItem
                    key={language.value}
                    value={language.label}
                    disabled={language.value === locked}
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
                    <Check aria-hidden className={cn("ml-auto", ticked ? "opacity-100" : "opacity-0")} />
                  </CommandItem>
                );
              })}
            </CommandGroup>
          </CommandList>
        </Command>
      </PopoverContent>
    </Popover>
  );
}
