import { Check, Edit2, X } from "lucide-react";
import { Button } from "../ui/button";
import { formatHotkey } from "@/lib/hotkey-utils";
import { useEffect, useRef } from "react";
import { formatBareModifierDisplay } from "./formatBareModifierDisplay";
import type { BareModifierSpec, HotkeyCaptureMode } from "./types";

/** Says what was captured, and why a key can't be used, as it happens. */
function CaptureFeedback({
  announcement,
  validationError,
  conflictWarning,
}: {
  announcement: string;
  validationError: string;
  conflictWarning: string;
}) {
  return (
    <div aria-live="polite">
      <span className="sr-only">{announcement}</span>
      {validationError ? (
        <p className="mt-1 text-xs text-destructive">{validationError}</p>
      ) : conflictWarning ? (
        <p className="mt-1 text-xs text-warn">{conflictWarning}</p>
      ) : null}
    </div>
  );
}

/** Focus starts on the capture area, so Tab goes on to the buttons after it. */
function useFocusOnOpen() {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    ref.current?.focus();
  }, []);
  return ref;
}

interface HotkeyInlineViewProps {
  announcement: string;
  conflictWarning: string;
  mode?: HotkeyCaptureMode;
  pendingBareModifier: BareModifierSpec | null;
  pendingHotkey: string;
  currentKeysDisplay: string;
  value: string;
  placeholder?: string;
  validationError: string;
}

export function HotkeyInlineView({
  pendingBareModifier,
  pendingHotkey,
  currentKeysDisplay,
  value,
  placeholder,
  validationError,
  conflictWarning,
  announcement,
  mode,
}: HotkeyInlineViewProps) {
  const focusRef = useFocusOnOpen();
  return (
    <div
      ref={focusRef}
      tabIndex={-1}
      role="group"
      aria-label="Press the new shortcut. Escape cancels."
      className="min-w-0 flex-1 outline-none"
    >
      <div className="flex min-h-8 items-center font-mono text-sm">
        {pendingBareModifier ? (
          <span className="text-foreground">{formatBareModifierDisplay(pendingBareModifier, mode)}</span>
        ) : pendingHotkey ? (
          formatHotkey(pendingHotkey)
        ) : currentKeysDisplay ? (
          <span className="text-foreground">{currentKeysDisplay}</span>
        ) : value ? (
          formatHotkey(value)
        ) : (
          <span className="text-muted-foreground">{placeholder || "Press keys…"}</span>
        )}
      </div>
      <CaptureFeedback
        announcement={announcement}
        validationError={validationError}
        conflictWarning={conflictWarning}
      />
    </div>
  );
}

interface HotkeyDisplayViewProps {
  value: string;
  placeholder?: string;
  saveStatus: "idle" | "success" | "error";
  onEdit: () => void;
}

export function HotkeyDisplayView({
  value,
  placeholder,
  saveStatus,
  onEdit,
}: HotkeyDisplayViewProps) {
  return (
    <div className="space-y-2">
      <div className="flex items-center gap-2">
        <div className="flex-1 flex items-center">
          {value ? (
            formatHotkey(value)
          ) : (
            <span className="text-muted-foreground">{placeholder || "No hotkey set"}</span>
          )}
        </div>
        <Button size="icon" onClick={onEdit} title="Change hotkey">
          <Edit2 />
        </Button>
      </div>
      {saveStatus === "success" && (
        <div className="flex items-center gap-1 text-sm text-sage">
          <Check className="w-3 h-3" />
          <span>Hotkey updated successfully</span>
        </div>
      )}
    </div>
  );
}

interface HotkeyEditViewProps {
  editLabel: string | null;
  pendingHotkey: string;
  currentKeysDisplay: string;
  canSave: boolean;
  validationError: string;
  conflictWarning: string;
  announcement: string;
  onSave: () => void;
  onCancel: () => void;
}

export function HotkeyEditView({
  editLabel,
  pendingHotkey,
  currentKeysDisplay,
  canSave,
  validationError,
  conflictWarning,
  announcement,
  onSave,
  onCancel,
}: HotkeyEditViewProps) {
  const focusRef = useFocusOnOpen();
  return (
    <div
      ref={focusRef}
      tabIndex={-1}
      role="group"
      aria-label="Press the new shortcut. Escape cancels."
      className="space-y-2 outline-none"
    >
      <div className="flex items-center gap-2">
        <div className="flex-1 flex items-center">
          {editLabel ? (
            <span className="text-foreground">{editLabel}</span>
          ) : pendingHotkey ? (
            formatHotkey(pendingHotkey)
          ) : currentKeysDisplay ? (
            <span className="text-foreground">{currentKeysDisplay}</span>
          ) : (
            <span className="text-muted-foreground">Press keys to set hotkey</span>
          )}
        </div>
        <Button
          size="icon"
          variant="default"
          onClick={onSave}
          disabled={!canSave}
          title="Save hotkey"
        >
          <Check className="w-4 h-4" />
        </Button>
        <Button size="icon" variant="outline" onClick={onCancel} title="Cancel">
          <X className="w-4 h-4" />
        </Button>
      </div>
      {canSave && !validationError && (
        <div className="flex items-center gap-2">
          <span className="text-xs text-muted-foreground">Click ✓ to save</span>
        </div>
      )}
      <CaptureFeedback
        announcement={announcement}
        validationError={validationError}
        conflictWarning={conflictWarning}
      />
    </div>
  );
}
