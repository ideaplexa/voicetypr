import { ChevronDown } from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { AppBrandIcon } from "@/components/icons/BrandMarks";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { cn } from "@/lib/utils";
import { normalizeAppOrSiteTarget } from "@/types/writing";

const COMMON_SITES = [
  "chatgpt.com",
  "claude.ai",
  "gemini.google.com",
  "t3.chat",
  "mail.google.com",
  "app.slack.com",
  "linear.app",
  "github.com",
];

const TARGET_APPS_TTL_MS = 20_000;

let discoveredAppsCache: { fetchedAt: number; names: string[] } | null = null;
let discoveredAppsInFlight: Promise<string[]> | null = null;

function discoveredApps(): Promise<string[]> {
  const now = Date.now();
  if (discoveredAppsCache && now - discoveredAppsCache.fetchedAt < TARGET_APPS_TTL_MS) {
    return Promise.resolve(discoveredAppsCache.names);
  }
  if (discoveredAppsInFlight) return discoveredAppsInFlight;
  discoveredAppsInFlight = invoke<unknown>("list_target_apps")
    .then((value) => (Array.isArray(value) ? value.filter((name): name is string => typeof name === "string") : []))
    .then((names) => {
      discoveredAppsCache = { fetchedAt: Date.now(), names };
      return names;
    })
    .catch(() => [])
    .finally(() => {
      discoveredAppsInFlight = null;
    });
  return discoveredAppsInFlight;
}

function unique(values: string[]): string[] {
  const seen = new Set<string>();
  return values.filter((value) => {
    const key = value.toLowerCase();
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

/** Compact picker for an app name or website target, with free typed/pasted input. */
export function AppOrSitePicker({
  value,
  onChange,
  onCommit,
  placeholder = "App or website",
  ariaLabel,
  disabled,
  autoFocus,
  className,
}: {
  value: string;
  onChange: (value: string) => void;
  /** Called for blur, Enter or a picked suggestion instead of only updating the draft. */
  onCommit?: (value: string) => void;
  placeholder?: string;
  ariaLabel: string;
  disabled?: boolean;
  autoFocus?: boolean;
  className?: string;
}) {
  const [open, setOpen] = useState(false);
  const [apps, setApps] = useState<string[]>([]);
  const containerRef = useRef<HTMLDivElement>(null);
  const popoverRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const listId = useId();
  /** The option the arrow keys are on; -1 leaves Enter to the typed text. */
  const [active, setActive] = useState(-1);
  const changeOpen = (next: boolean) => {
    setOpen(next);
    setActive(-1);
    // Focus stays in the field, so typing filters and the arrow keys pick.
    if (next) inputRef.current?.focus();
  };

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    void discoveredApps().then((names) => {
      if (!cancelled) setApps(names);
    });
    return () => {
      cancelled = true;
    };
  }, [open]);

  const query = value.trim().toLowerCase();
  const cleanValue = normalizeAppOrSiteTarget(value);
  const suggestions = useMemo(() => {
    const matches = (name: string) => !query || name.toLowerCase().includes(query);
    const sites = COMMON_SITES.filter(matches).slice(0, query ? 8 : 6);
    const found = unique(apps).filter(matches).slice(0, query ? 10 : 8);
    const typed =
      cleanValue &&
      cleanValue.length > 1 &&
      ![...found, ...sites].some((name) => name.toLowerCase() === cleanValue.toLowerCase())
        ? [cleanValue]
        : [];
    return { typed, sites, apps: found };
  }, [apps, query, cleanValue]);
  // In the order they are shown, so an index is a position in the list.
  const options = [...suggestions.typed, ...suggestions.sites, ...suggestions.apps];
  const activeId = open && active >= 0 && active < options.length ? `${listId}-${active}` : undefined;
  useEffect(() => {
    if (activeId) document.getElementById(activeId)?.scrollIntoView?.({ block: "nearest" });
  }, [activeId]);

  const commit = (raw: string) => {
    const clean = normalizeAppOrSiteTarget(raw);
    if (!clean) return;
    if (onCommit) {
      onCommit(clean);
    } else {
      onChange(clean);
    }
    changeOpen(false);
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const down = event.key === "ArrowDown";
      if (!open) {
        setOpen(true);
        setActive(down ? 0 : options.length - 1);
      } else if (options.length > 0) {
        setActive((current) =>
          down ? (current + 1) % options.length : current <= 0 ? options.length - 1 : current - 1,
        );
      }
    } else if (event.key === "Enter") {
      event.preventDefault();
      commit(activeId ? options[active] : value);
    } else if (event.key === "Escape" && open) {
      event.stopPropagation();
      changeOpen(false);
    }
  };

  const renderOption = (name: string, index: number, kind?: "app" | "site") => (
    <button
      key={`${kind ?? "typed"}:${name}`}
      id={`${listId}-${index}`}
      type="button"
      role="option"
      tabIndex={-1}
      aria-selected={active === index || value.trim().toLowerCase() === name.toLowerCase()}
      className={cn(
        "flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-[13px] outline-none transition-colors hover:bg-muted",
        active === index && "bg-muted ring-1 ring-ring",
      )}
      onMouseDown={(event) => event.preventDefault()}
      onClick={() => commit(name)}
    >
      <AppBrandIcon appName={name} size={4} />
      <span className="min-w-0 flex-1 truncate">{kind ? name : `Use “${name}”`}</span>
      {kind ? <span className="text-[10px] uppercase tracking-wide text-muted-foreground">{kind}</span> : null}
    </button>
  );

  return (
    <div ref={containerRef} className={cn("flex min-w-0 items-center gap-1.5", className)}>
      <Input
        ref={inputRef}
        role="combobox"
        aria-label={ariaLabel}
        aria-expanded={open}
        aria-controls={listId}
        aria-autocomplete="list"
        aria-activedescendant={activeId}
        autoComplete="off"
        autoFocus={autoFocus}
        value={value}
        disabled={disabled}
        placeholder={placeholder}
        className="min-w-0 flex-1"
        onChange={(event) => {
          setActive(-1);
          onChange(event.target.value);
        }}
        onBlur={(event) => {
          const next = event.relatedTarget as Node | null;
          if (
            next &&
            (containerRef.current?.contains(next) || popoverRef.current?.contains(next))
          ) {
            return;
          }
          commit(value);
        }}
        onKeyDown={handleKeyDown}
      />
      <Popover open={open} onOpenChange={changeOpen}>
        <PopoverTrigger
          render={
            <Button
              type="button"
              variant="outline"
              size="icon-sm"
              aria-label={`${ariaLabel} suggestions`}
              disabled={disabled}
              onMouseDown={(event) => event.preventDefault()}
            />
          }
        >
          <ChevronDown className="size-3.5" aria-hidden />
        </PopoverTrigger>
        <PopoverContent
          ref={popoverRef}
          align="end"
          initialFocus={false}
          finalFocus={false}
          className="w-72 gap-2 p-2"
          onMouseDown={(event) => event.preventDefault()}
        >
          <div role="listbox" id={listId} aria-label={`${ariaLabel} suggestions`}>
            {suggestions.typed.map((name) => renderOption(name, 0))}
            {suggestions.sites.length > 0 ? (
              <div role="group" aria-label="Common websites">
                <div className="px-2 pb-1 text-[11px] font-medium text-muted-foreground">Websites</div>
                {suggestions.sites.map((site, index) =>
                  renderOption(site, suggestions.typed.length + index, "site"),
                )}
              </div>
            ) : null}
            {suggestions.apps.length > 0 ? (
              <div role="group" aria-label="Apps">
                <div className="px-2 pb-1 pt-1 text-[11px] font-medium text-muted-foreground">Apps</div>
                {suggestions.apps.map((app, index) =>
                  renderOption(app, suggestions.typed.length + suggestions.sites.length + index, "app"),
                )}
              </div>
            ) : null}
          </div>
          {suggestions.sites.length === 0 && suggestions.apps.length === 0 ? (
            <p className="px-2 py-1.5 text-xs text-muted-foreground">Press Enter to use what you typed.</p>
          ) : null}
        </PopoverContent>
      </Popover>
    </div>
  );
}
