import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Button } from "@/components/settings/SettingsButton";
import { Input } from "@/components/ui/input";
import { languages, tinyAsrLanguages } from "@/components/languages";
import { useTauriEvent } from "@/hooks/useTauriEvent";

export interface Pack {
  id: string;
  languages: string[];
  downloadBytes: number;
  diskBytes: number;
  installed: boolean;
}

const popular = ["en-es-it-pt", "bn", "hi-mr-ur", "ar", "fr-de", "ja", "zh"];
const names = new Map(
  [...languages, ...tinyAsrLanguages].map(({ value, label }) => [value, label]),
);
const label = (code: string) => (code === "bn" ? "Bangla (Bengali)" : (names.get(code) ?? code));
const size = (bytes: number) => (bytes / 1_000_000).toFixed(1) + " MB";

export function packList(packs: Pack[], language: string, query: string) {
  const rank = (pack: Pack) => {
    const index = popular.indexOf(pack.id);
    if (pack.languages.includes(language))
      return (pack.installed ? -300 : -200) + pack.languages.length;
    return pack.installed ? -100 : index < 0 ? 100 : index;
  };
  return packs
    .filter((p) =>
      [p.id, ...p.languages.map(label)]
        .join(" ")
        .toLowerCase()
        .includes(query.trim().toLowerCase()),
    )
    .sort((a, b) => rank(a) - rank(b));
}

interface Props {
  active: boolean;
  language: string;
  select: () => void;
  refresh: () => Promise<void>;
}

export function TinyAsrPacks({ active, language, select, refresh }: Props) {
  const [packs, setPacks] = useState<Pack[]>([]);
  const [query, setQuery] = useState("");
  const [busy, setBusy] = useState<string>();
  const [percent, setPercent] = useState(0);
  const [problem, setProblem] = useState("");
  const [expanded, setExpanded] = useState(false);
  useEffect(() => {
    void invoke<Pack[]>("tinyasr_packs")
      .then(setPacks)
      .catch(() => setProblem("Couldn't load language packs."));
  }, []);
  useTauriEvent<{ id: string; percent: number }>("tinyasr-progress", (event) => {
    if (event.id === busy) setPercent(event.percent);
  });
  async function change(pack: Pack) {
    setBusy(pack.id);
    setPercent(0);
    setProblem("");
    try {
      await invoke("change_tinyasr_pack", { id: pack.id, download: !pack.installed });
      setPacks(await invoke<Pack[]>("tinyasr_packs"));
      await refresh();
    } catch (error) {
      setProblem(typeof error === "string" ? error : "Couldn't update TinyASR. Try again.");
    } finally {
      setBusy(undefined);
    }
  }
  const matches = (p: Pack) => language === "auto" || p.languages.includes(language);
  const ready = packs.some((p) => matches(p) && p.installed);
  const visible = packList(packs, language, query);
  const open = expanded || active;
  return (
    <section className="rounded-[14px] border border-border bg-card p-4 text-sm">
      <div className="flex items-center justify-between gap-3">
        <div>
          <h3 className="font-medium">TinyASR — Compact Offline</h3>
          <p className="mt-1 text-xs text-muted-foreground">
            73 languages · CPU only · Download just the languages you speak.
          </p>
        </div>
        {active ? (
          <span className="text-xs font-medium">Selected</span>
        ) : (
          <Button variant="outline" onClick={() => setExpanded(!expanded)} aria-expanded={open}>
            {open ? "Hide packs" : "Language packs"}
          </Button>
        )}
      </div>
      {problem && (
        <p role="alert" className="mt-2 text-destructive">
          {problem}
        </p>
      )}
      {open && (
        <>
          <div className="my-3 flex items-center justify-between gap-2 text-xs">
            <p>
              {!packs.length
                ? "Loading packs…"
                : ready
                  ? language === "auto"
                    ? "Detects speech across installed languages."
                    : label(language) + " is ready."
                  : packs.some(matches)
                    ? language === "auto"
                      ? "Download a pack to get started."
                      : "Download a pack for " + label(language) + "."
                    : "Choose a supported language or Auto-detect above."}
            </p>
            {!active && (
              <Button onClick={select} disabled={!packs.some((p) => p.installed) || !!busy}>
                Use TinyASR
              </Button>
            )}
          </div>
          <Input
            aria-label="Search TinyASR languages"
            placeholder="Search languages or codes"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
          />
          <div className="mt-2 max-h-72 divide-y divide-border overflow-y-auto">
            {visible.map((p) => (
              <div key={p.id} className="flex items-center justify-between gap-3 py-2">
                <div className="min-w-0">
                  <p className="text-[13px]">{p.languages.map(label).join(", ")}</p>
                  <p className="text-xs text-muted-foreground">
                    {p.installed
                      ? size(p.diskBytes) + " installed"
                      : size(p.downloadBytes) + " download"}
                  </p>
                </div>
                <Button
                  variant="outline"
                  disabled={!!busy}
                  aria-label={
                    (p.installed ? "Remove " : "Download ") + p.languages.map(label).join(", ")
                  }
                  onClick={() => void change(p)}
                >
                  {busy === p.id
                    ? p.installed
                      ? "Removing…"
                      : percent + "%"
                    : p.installed
                      ? "Remove"
                      : "Download"}
                </Button>
              </div>
            ))}
            {!visible.length && packs.length > 0 && (
              <p className="py-2 text-muted-foreground">No matching languages.</p>
            )}
          </div>
        </>
      )}
    </section>
  );
}
