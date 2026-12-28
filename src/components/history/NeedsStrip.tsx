import { useState, type ComponentType } from "react";
import { AudioLines, BadgeCheck, Compass, Download, Keyboard, Languages, Mic, RotateCcw, ShieldAlert } from "lucide-react";
import { Button } from "@/components/settings/SettingsButton";
import type { NeedRow } from "@/lib/home-needs";

const needIcons: Record<NeedRow["icon"], ComponentType<{ className?: string }>> = {
  retry: RotateCcw,
  update: Download,
  license: BadgeCheck,
  microphone: Mic,
  accessibility: ShieldAlert,
  source: AudioLines,
  setup: Compass,
  language: Languages,
  shortcut: Keyboard,
};

function Row({ row, onAct }: { row: NeedRow; onAct: (row: NeedRow) => void }) {
  const Icon = needIcons[row.icon];
  const { alternative, discard } = row;
  const discardLabel = row.discardLabel ?? "Discard";
  return (
    <li className="flex flex-wrap items-center gap-3 px-3.5 py-2">
      <Icon aria-hidden className="size-4 shrink-0 text-muted-foreground" />
      <div className="min-w-0 flex-1">
        <p className="text-[13px] leading-[normal] font-medium text-foreground">{row.title}</p>
        <p className="mt-0.5 text-xs leading-[normal] text-muted-foreground">{row.description}</p>
      </div>
      <Button variant="outline" size="sm" disabled={row.disabled} onClick={() => onAct(row)} aria-label={`${row.button}: ${row.title}`}>{row.button}</Button>
      {alternative && <Button variant="outline" size="sm" disabled={row.disabled} aria-label={`Try another model: ${row.title}`} onClick={() => onAct({ ...row, action: alternative })}>Try another model</Button>}
      {discard && <Button variant="ghost" size="sm" aria-label={`${discardLabel}: ${row.title}`} onClick={() => onAct({ ...row, action: discard })}>{discardLabel}</Button>}
    </li>
  );
}

/** The top thing that needs the user; the rest stay behind a height-capped toggle. */
export function NeedsStrip({ rows, onAct }: { rows: NeedRow[]; onAct: (row: NeedRow) => void }) {
  const [expanded, setExpanded] = useState(false);
  if (rows.length === 0) return null;
  const more = rows.length - 1;
  return (
    <section aria-label="Needs you" className="shrink-0 rounded-[12px] border border-border bg-card">
      <ul className="max-h-56 divide-y divide-border overflow-y-auto">
        {(expanded ? rows : rows.slice(0, 1)).map((row) => <Row key={row.id} row={row} onAct={onAct} />)}
      </ul>
      {more > 0 && (
        <button
          type="button"
          aria-expanded={expanded}
          onClick={() => setExpanded((open) => !open)}
          className="w-full rounded-b-[12px] border-t border-border px-3.5 py-1.5 text-left text-xs font-medium text-sage hover:underline focus-visible:outline-2 focus-visible:outline-ring"
        >
          {expanded ? "Show less" : `+${more} more`}
        </button>
      )}
    </section>
  );
}
