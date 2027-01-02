import { Button } from "@/components/settings/SettingsButton";
import { Input } from "@/components/ui/input";
import { formatModelSize } from "@/lib/formatModelSize";
import { Download, Search } from "lucide-react";
import { DownloadProgress, SourceRowButton } from "./SourceRow";
import { packList, packNames, type TinyAsrPacksState } from "./useTinyAsrPacks";

/** The TinyASR row's drawer: search, then one line per language pack. */
export function TinyAsrPackList({
  tinyasr: { packs, busy, change, query, setQuery },
  language,
}: {
  tinyasr: TinyAsrPacksState;
  language: string;
}) {
  const visible = packList(packs, language, query);
  return (
    // The drawer sits inside the models radio group: its keys must not pick a model.
    <div className="pb-2 pl-14 pr-4" onKeyDown={(event) => event.stopPropagation()}>
      <div className="relative">
        <Search className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-muted-foreground" aria-hidden />
        <Input
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          placeholder="Search languages"
          aria-label="Search languages"
          className="h-8 rounded-[8px] pl-8 text-xs"
        />
      </div>
      <div className="mt-1 max-h-[264px] divide-y divide-border overflow-y-auto">
        {visible.map((pack) => {
          const names = packNames(pack);
          const current = busy?.id === pack.id ? busy : null;
          return (
            <div key={pack.id} className="flex min-h-[42px] items-center gap-3 py-1.5">
              <p className="min-w-0 flex-1 text-[13px] text-foreground">{names}</p>
              <span className="w-14 shrink-0 text-right text-xs tabular-nums text-muted-foreground">
                {formatModelSize(pack.installed ? pack.diskBytes : pack.downloadBytes)}
              </span>
              <span className="flex w-36 shrink-0 justify-end">
                {current?.download ? (
                  <DownloadProgress label={`Downloading ${names}`} percent={current.percent} />
                ) : pack.installed ? (
                  <Button
                    variant="ghost"
                    size="sm"
                    className="h-7 px-2 text-xs text-muted-foreground"
                    disabled={Boolean(busy)}
                    aria-label={`Remove ${names}`}
                    onClick={() => void change(pack.id, false).catch(() => undefined)}
                  >
                    {current ? "Removing…" : "Remove"}
                  </Button>
                ) : (
                  <SourceRowButton
                    disabled={Boolean(busy)}
                    aria-label={`Download ${names}`}
                    onClick={() => void change(pack.id, true).catch(() => undefined)}
                  >
                    <Download className="size-3.5" />
                    Download
                  </SourceRowButton>
                )}
              </span>
            </div>
          );
        })}
        {!visible.length ? (
          <p className="py-2 text-xs text-muted-foreground">
            {packs.length ? "No matching languages." : "Loading packs…"}
          </p>
        ) : null}
      </div>
    </div>
  );
}
