import { languages, tinyAsrLanguages } from "@/components/languages";
import { useTauriEvent } from "@/hooks/useTauriEvent";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

export interface Pack {
  id: string;
  languages: string[];
  downloadBytes: number;
  diskBytes: number;
  installed: boolean;
}

export interface PackChange {
  id: string;
  download: boolean;
  percent: number;
  /** Seen only through its events: this view didn't start it. */
  external?: boolean;
}

/** How long a download this view didn't start may stay silent before it is dropped. */
const SILENT_MS = 60_000;

const popular = ["en-es-it-pt", "bn", "hi-mr-ur", "ar", "fr-de", "ja", "zh"];
/** Mirrors `pack_priority` in tinyasr/catalog.rs: the best English packs come first. */
const english = ["en-ru-uk", "en-es-it-pt"];
const names = new Map(
  [...languages, ...tinyAsrLanguages].map(({ value, label }) => [value, label]),
);

export const packLanguage = (code: string) =>
  code === "bn" ? "Bangla (Bengali)" : (names.get(code) ?? code);

export const packNames = (pack: Pack) => pack.languages.map(packLanguage).join(", ");

/** Installed packs first, then the ones for `language`, best first. */
export function packList(packs: Pack[], language: string, query: string) {
  const rank = (pack: Pack) => {
    const installed = pack.installed ? 0 : 1;
    if (pack.languages.includes(language)) {
      const tier = language === "en" ? english.indexOf(pack.id) : 0;
      return [installed, 0, tier < 0 ? english.length : tier, pack.languages.length];
    }
    const index = popular.indexOf(pack.id);
    return [installed, 1, index < 0 ? popular.length : index, 0];
  };
  const needle = query.trim().toLowerCase();
  return packs
    .filter((pack) => [pack.id, ...pack.languages.map(packLanguage)].join(" ").toLowerCase().includes(needle))
    .sort((a, b) => {
      const other = rank(b);
      return rank(a).reduce((order, value, index) => order || value - other[index], 0);
    });
}

/**
 * TinyASR's packs and the one change in flight. Held above the row so a download
 * keeps its progress while the row's drawer is closed or the row moves.
 */
export function useTinyAsrPacks(available: boolean, refresh: () => Promise<unknown>) {
  const [packs, setPacks] = useState<Pack[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [busy, setBusy] = useState<PackChange | null>(null);
  const [problem, setProblem] = useState("");
  /** The drawer as the user left it; null until they touch it. */
  const [open, setOpen] = useState<boolean | null>(null);
  const [query, setQuery] = useState("");
  const own = useRef<string | null>(null);
  const installed = useRef(new Set<string>());

  const show = useCallback((next: Pack[] | null) => {
    const list = next ?? [];
    installed.current = new Set(list.filter((pack) => pack.installed).map((pack) => pack.id));
    setPacks(list);
    setLoaded(true);
    setBusy((now) => (now?.external && installed.current.has(now.id) ? null : now));
  }, []);
  const load = useCallback(() => invoke<Pack[] | null>("tinyasr_packs").then(show), [show]);
  const reload = useCallback(() => {
    if (available) void load().catch(() => setProblem("Couldn't load language packs."));
  }, [available, load]);
  useEffect(() => {
    if (!available) return;
    void invoke<Pack[] | null>("tinyasr_packs").then(show, () => setProblem("Couldn't load language packs."));
  }, [available, show]);
  useTauriEvent("recognition-availability", reload);
  useTauriEvent<{ id: string; percent: number }>("tinyasr-progress", ({ id, percent }) => {
    if (own.current) {
      if (own.current === id) setBusy({ id, download: true, percent });
    } else if (!installed.current.has(id)) {
      setBusy({ id, download: true, percent, external: true });
    }
  });
  useEffect(() => {
    if (!busy?.external) return;
    const timer = window.setTimeout(() => setBusy(null), SILENT_MS);
    return () => window.clearTimeout(timer);
  }, [busy]);

  /** Downloads or removes one pack; false when busy, cancelled or refused. */
  const change = useCallback(
    async (id: string, download: boolean): Promise<boolean> => {
      // One change at a time: a second click is a no-op, never a backend error.
      if (own.current !== null || busy) return false;
      own.current = id;
      setBusy({ id, download, percent: 0 });
      setProblem("");
      try {
        await invoke("change_tinyasr_pack", { id, download });
        await load();
        await refresh();
        return true;
      } catch (error) {
        const message = typeof error === "string" ? error : error instanceof Error ? error.message : "";
        if (message.includes("cancelled") || message.includes("Another TinyASR change is in progress")) {
          return false;
        }
        setProblem(typeof error === "string" ? error : "Couldn't update TinyASR. Try again.");
        throw error;
      } finally {
        own.current = null;
        setBusy(null);
      }
    },
    [busy, load, refresh],
  );

  const cancel = useCallback(() => {
    void invoke("cancel_tinyasr_download").catch(() => undefined);
  }, []);

  return { packs, loaded, busy, problem, change, cancel, open, setOpen, query, setQuery };
}

export type TinyAsrPacksState = ReturnType<typeof useTinyAsrPacks>;

/** Generation counter for a multi-pack download loop. */
export function usePackRun() {
  const run = useRef(0);
  return useMemo(() => ({
    current: () => run.current,
    start: () => ++run.current,
    bump: () => { run.current += 1; },
  }), []);
}
