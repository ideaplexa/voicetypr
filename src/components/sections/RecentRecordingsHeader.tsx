import { PageHeader } from "@/components/settings/settings-ui";
import { Button } from "@/components/settings/SettingsButton";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  DropdownMenuSub,
  DropdownMenuSubTrigger,
  DropdownMenuSubContent,
  DropdownMenuSeparator,
} from "@/components/ui/dropdown-menu";
import { MoreHorizontal } from "lucide-react";
import { isMacOS } from "@/lib/platform";
import { shortcutVerb } from "@/lib/shortcut-display";
import type { RecordingMode } from "@/types";

export interface RecentRecordingsHeaderProps {
  historyLength: number;
  shortcut?: { mode: RecordingMode; keys: string };
  onTranscribeFile?: () => void;
  onExport: () => void;
  onExportText: (format: "txt" | "md") => void;
  onClearAll: () => void;
}

export function RecentRecordingsHeader({
  historyLength,
  shortcut,
  onTranscribeFile,
  onExport,
  onExportText,
  onClearAll,
}: RecentRecordingsHeaderProps) {
  const count = `${historyLength.toLocaleString()} dictation${historyLength === 1 ? "" : "s"}`;
  const trigger = shortcut ? `${shortcutVerb(shortcut.mode)} ${shortcut.keys} in any app · ` : "";
  return (
    <PageHeader
      title="History"
      description={`${trigger}${count}, stored only on this ${isMacOS ? "Mac" : "PC"}`}
      action={
        <>
          {onTranscribeFile && (
            <Button
              type="button"
              variant="outline"
              onClick={onTranscribeFile}
              className="h-[35px] rounded-[10px] bg-card px-4 text-[13px] font-medium text-muted-foreground"
            >
              Transcribe a file…
            </Button>
          )}
          {historyLength > 0 && (
            <DropdownMenu>
              <DropdownMenuTrigger
                render={
                  <Button
                    type="button"
                    variant="outline"
                    aria-label="History actions"
                    className="h-[35px] rounded-[10px] bg-card px-3 text-[13px] text-muted-foreground"
                  />
                }
              >
                <MoreHorizontal className="size-4" />
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                <DropdownMenuSub>
                  <DropdownMenuSubTrigger>Export</DropdownMenuSubTrigger>
                  <DropdownMenuSubContent>
                    <DropdownMenuItem onClick={onExport}>JSON (.json)</DropdownMenuItem>
                    <DropdownMenuItem onClick={() => onExportText("txt")}>
                      Plain text (.txt)
                    </DropdownMenuItem>
                    <DropdownMenuItem onClick={() => onExportText("md")}>
                      Markdown (.md)
                    </DropdownMenuItem>
                  </DropdownMenuSubContent>
                </DropdownMenuSub>
                <DropdownMenuSeparator />
                <DropdownMenuItem variant="destructive" onClick={onClearAll}>
                  Clear all
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          )}
        </>
      }
    />
  );
}
