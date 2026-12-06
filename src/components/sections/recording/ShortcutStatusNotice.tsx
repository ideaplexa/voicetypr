import { AlertCircle } from "lucide-react";
import { Button } from "@/components/settings/SettingsButton";
import { shortcutNeed } from "@/lib/home-needs";
import { describeShortcutStatus, useShortcutStatus } from "@/lib/shortcut-status";

/** The Recording page's notice for a stored shortcut that can't record, with Home's one action. */
export function ShortcutStatusNotice({ onChoose }: { onChoose: () => void }) {
  const reason = describeShortcutStatus(useShortcutStatus());
  if (!reason) return null;
  const need = shortcutNeed(reason);
  return (
    <div role="alert" className="mt-3 rounded-lg border border-warn/25 bg-warn-bg p-3 text-xs text-foreground">
      <div className="flex items-start gap-2">
        <AlertCircle aria-hidden className="mt-0.5 size-4 shrink-0 text-warn" />
        <p className="flex-1">{need.description}</p>
      </div>
      <Button size="sm" variant="outline" className="mt-2" onClick={onChoose}>
        {need.button}
      </Button>
    </div>
  );
}
