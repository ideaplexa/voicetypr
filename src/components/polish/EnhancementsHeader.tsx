import { useState } from "react";
import { InfoButton, PageHeader } from "@/components/settings/settings-ui";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Switch } from "@/components/settings/SettingsSwitch";

/** Polish page header with the single master on/off truth. */
export function EnhancementsHeader({
  enabled,
  disabled = false,
  onCheckedChange,
}: {
  enabled: boolean;
  disabled?: boolean;
  onCheckedChange: (enabled: boolean) => void;
}) {
  const [showGuide, setShowGuide] = useState(false);

  return (
    <>
      <PageHeader
        title="Polish"
        description="Turn rough dictation into clean, ready-to-send text."
        action={
          <div className="flex items-center gap-2 pt-1">
            <InfoButton label="How Polish works" onClick={() => setShowGuide(true)} />
            <Switch aria-label="Polish" checked={enabled} disabled={disabled} onCheckedChange={onCheckedChange} />
          </div>
        }
      />
      <Dialog open={showGuide} onOpenChange={setShowGuide}>
        <DialogContent className="max-w-lg">
          <DialogHeader>
            <DialogTitle>How Polish works</DialogTitle>
            <DialogDescription>Three independent choices shape the final text.</DialogDescription>
          </DialogHeader>
          <div className="space-y-3 text-sm text-muted-foreground">
            <p><strong className="text-foreground">Provider</strong> chooses the AI account or app on this computer Polish uses.</p>
            <p><strong className="text-foreground">Style</strong> chooses how much Polish reshapes your words, from cleanup only to code-ready text.</p>
            <p><strong className="text-foreground">Language</strong> chooses whether the final text stays in the language you speak or is written in another language.</p>
          </div>
        </DialogContent>
      </Dialog>
    </>
  );
}
