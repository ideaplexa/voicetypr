import { ChevronDown } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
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
  className,
}: {
  value: string;
  onChange: (value: string) => void;
  /** Called for blur, Enter or a picked suggestion instead of only updating the draft. */
  onCommit?: (value: string) => void;
  placeholder?: string;
  ariaLabel: string;
  disabled?: boolean;
  className?: string;
}) {
  const [open, setOpen] = useState(false);
  const [apps, setApps] = useState<string[]>([]);
  const containerRef = useRef<HTMLDivElement>(null);
  const popoverRef = useRef<HTMLDivElement>(null);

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
    return {
      sites: COMMON_SITES.filter(matches).slice(0, query ? 8 : 6),
      apps: unique(apps).filter(matches).slice(0, query ? 10 : 8),
    };
  }, [apps, query]);

  const commit = (raw: string) => {
    const clean = normalizeAppOrSiteTarget(raw);
    if (!clean) return;
    if (onCommit) {
      onCommit(clean);
    } else {
      onChange(clean);
    }
    setOpen(false);
  };

  const renderOption = (name: string, kind: "app" | "site") => (
    <button
      key={`${kind}:${name}`}
      type="button"
      role="option"
      aria-selected={value.trim().toLowerCase() === name.toLowerCase()}
      className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-[13px] outline-none transition-colors hover:bg-muted focus-visible:bg-muted"
      onMouseDown={(event) => event.preventDefault()}
      onClick={() => commit(name)}
    >
      <AppBrandIcon appName={name} size={4} />
      <span className="min-w-0 flex-1 truncate">{name}</span>
      <span className="text-[10px] uppercase tracking-wide text-muted-foreground">{kind}</span>
    </button>
  );

  return (
    <div ref={containerRef} className={cn("flex min-w-0 items-center gap-1.5", className)}>
      <Input
        aria-label={ariaLabel}
        value={value}
        disabled={disabled}
        placeholder={placeholder}
        className="min-w-0 flex-1"
        onChange={(event) => onChange(event.target.value)}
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
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.preventDefault();
            commit(value);
          }
          if (event.key === "Escape") setOpen(false);
        }}
      />
      <Popover open={open} onOpenChange={setOpen}>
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
          className="w-72 gap-2 p-2"
          onMouseDown={(event) => event.preventDefault()}
        >
          {cleanValue && cleanValue.length > 1 && ![...suggestions.apps, ...suggestions.sites].some((name) => name.toLowerCase() === cleanValue.toLowerCase()) ? (
            <button
              type="button"
              className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-[13px] outline-none transition-colors hover:bg-muted focus-visible:bg-muted"
              onMouseDown={(event) => event.preventDefault()}
              onClick={() => commit(cleanValue)}
            >
              <AppBrandIcon appName={cleanValue} size={4} />
              <span className="min-w-0 flex-1 truncate">Use “{cleanValue}”</span>
            </button>
          ) : null}
          {suggestions.sites.length > 0 ? (
            <div role="group" aria-label="Common websites">
              <div className="px-2 pb-1 text-[11px] font-medium text-muted-foreground">Websites</div>
              <div role="listbox">{suggestions.sites.map((site) => renderOption(site, "site"))}</div>
            </div>
          ) : null}
          {suggestions.apps.length > 0 ? (
            <div role="group" aria-label="Apps">
              <div className="px-2 pb-1 pt-1 text-[11px] font-medium text-muted-foreground">Apps</div>
              <div role="listbox">{suggestions.apps.map((app) => renderOption(app, "app"))}</div>
            </div>
          ) : null}
          {suggestions.sites.length === 0 && suggestions.apps.length === 0 ? (
            <p className="px-2 py-1.5 text-xs text-muted-foreground">Press Enter to use what you typed.</p>
          ) : null}
        </PopoverContent>
      </Popover>
    </div>
  );
}
