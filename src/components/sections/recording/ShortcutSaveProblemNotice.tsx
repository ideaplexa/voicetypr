import { AlertCircle } from "lucide-react";
import { Button } from "@/components/settings/SettingsButton";
import type { ShortcutSaveProblem } from "@/lib/shortcut-save-problem";

/** A shortcut save that didn't happen: why, and the one way to try it again. */
export function ShortcutSaveProblemNotice({ problem }: { problem: ShortcutSaveProblem | null }) {
  if (!problem) return null;
  return (
    <div role="alert" className="mt-3 rounded-lg border border-warn/25 bg-warn-bg p-3 text-xs text-foreground">
      <div className="flex items-start gap-2">
        <AlertCircle aria-hidden className="mt-0.5 size-4 shrink-0 text-warn" />
        <p className="flex-1">{problem.reason}</p>
      </div>
      <Button size="sm" variant="outline" className="mt-2" onClick={problem.retry}>
        {problem.action ?? "Try again"}
      </Button>
    </div>
  );
}
