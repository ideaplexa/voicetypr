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
import { languages } from "./languages";

interface LanguageSelectionProps {
  value: string;
  onValueChange: (value: string) => void;
  className?: string;
  englishOnly?: boolean;
  supportedLanguages?: readonly string[];
}

export function LanguageSelection({
  value,
  onValueChange,
  className,
  englishOnly = false,
  supportedLanguages,
}: LanguageSelectionProps) {
  const [open, setOpen] = React.useState(false);

  const displayed = React.useMemo(() => {
    if (englishOnly) {
      return languages.filter((l) => l.value === "en");
    }
    if (supportedLanguages) {
      return languages.filter((l) => supportedLanguages.includes(l.value));
    }
    return languages;
  }, [englishOnly, supportedLanguages]);

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        render={
          <Button
            variant="outline"
            role="combobox"
            aria-label="Spoken language"
            aria-expanded={open}
            disabled={englishOnly}
            className={cn("w-48 justify-between", className)}
          />
        }
      >
        {englishOnly
          ? "English"
          : value
            ? languages.find((language) => language.value === value)?.label
            : "Select language"}
        <ChevronsUpDown className="opacity-50" />
      </PopoverTrigger>
      <PopoverContent className="w-[200px] p-0">
        <Command>
          <CommandInput placeholder="Search language..." className="h-9" />
          <CommandList>
            <CommandEmpty>No language found.</CommandEmpty>
            <CommandGroup>
              {displayed.map((language) => (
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
                  {language.label}
                  <Check
                    className={cn(
                      "ml-auto",
                      value === language.value ? "opacity-100" : "opacity-0",
                    )}
                  />
                </CommandItem>
              ))}
            </CommandGroup>
          </CommandList>
        </Command>
      </PopoverContent>
    </Popover>
  );
}
