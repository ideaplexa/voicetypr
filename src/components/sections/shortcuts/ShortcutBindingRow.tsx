import { KeyCaps } from "@/components/KeyCaps";
import { HotkeyInput } from "@/components/HotkeyInput";
import { Button } from "@/components/settings/SettingsButton";
import { Spinner } from "@/components/ui/spinner";
import {
  formatSuggestedShortcut,
  loneModifierShortcut,
  RECORDING_CAPTURE_RULES,
  useRecordingShortcutVerdict,
} from "@/hooks/useRecordingShortcutVerdict";
import { ValidationPresets } from "@/lib/keyboard-normalizer";
import type { ShortcutActionDefinition, ShortcutBinding } from "@/types/shortcuts";
import { Check, Pencil, Trash2, X } from "lucide-react";
import { useEffect, useRef, useState, type Dispatch, type SetStateAction } from "react";
import { bindingKeyCaps, singleKeyValidation, type EditingCapture } from "@/components/sections/shortcuts/shortcutUtils";

type ShortcutBindingRowProps = {
  pane?: boolean;
  binding: ShortcutBinding;
  action: ShortcutActionDefinition;
  editingCapture: EditingCapture | null;
  isSaving: boolean;
  editingDisabled: boolean;
  isCapturing: boolean;
  showRecordingCheckbox?: boolean;
  startEditing: (binding: ShortcutBinding) => void;
  saveEdit: () => void;
  cancelEdit: () => void;
  deleteBinding: (bindingId: string) => void;
  setEditingCapture: Dispatch<SetStateAction<EditingCapture | null>>;
};

export function ShortcutBindingRow({
  pane = false,
  binding,
  action,
  editingCapture,
  isSaving,
  editingDisabled,
  isCapturing,
  showRecordingCheckbox = action.action === "toggle_recording" ||
    action.action === "hold_to_record" ||
    action.action === "dictate_and_send" || action.action === "command_mode",
  startEditing,
  saveEdit,
  cancelEdit,
  deleteBinding,
  setEditingCapture,
}: ShortcutBindingRowProps) {
  const isEditing = editingCapture?.bindingId === binding.id;
  const capture = isEditing && showRecordingCheckbox ? editingCapture : null;
  const verdict = useRecordingShortcutVerdict(
    capture?.bareModifier
      ? loneModifierShortcut(capture.bareModifier, action.action === "hold_to_record")
      : capture?.combo
        ? { kind: "combo", shortcut: capture.combo }
        : null,
  );
  const refusal = verdict?.ok === false ? verdict : null;
  const [captureRevision, setCaptureRevision] = useState(0);
  // Closing the editor removes the control that had focus; Edit takes it back.
  const editRef = useRef<HTMLButtonElement>(null);
  const wasEditing = useRef(isEditing);
  useEffect(() => {
    if (wasEditing.current && !isEditing) editRef.current?.focus();
    wasEditing.current = isEditing;
  }, [isEditing]);

  if (isEditing && editingCapture) {
    return (
      <div
        key={binding.id}
        className="space-y-3 rounded-lg border border-sage/40 bg-sage-bg/40 p-3"
      >
        <div className="flex items-start gap-2">
          <HotkeyInput
            key={captureRevision}
            inline
            onCancel={cancelEdit}
            mode={action.action === "hold_to_record" ? "hold" : "toggle"}
            value={editingCapture.combo}
            onChange={(combo) =>
              setEditingCapture((prev) =>
                prev && prev.combo !== combo
                  ? {
                      ...prev,
                      combo,
                      bareModifier: null,
                    }
                  : prev,
              )
            }
            placeholder="Press a key or key combo"
            validationRules={
              showRecordingCheckbox && action.action !== "command_mode"
                ? RECORDING_CAPTURE_RULES
                : action.allows_single_key
                  ? singleKeyValidation
                  : ValidationPresets.standard()
            }
            onBareModifier={
              showRecordingCheckbox && action.action !== "command_mode"
                ? (spec) =>
                    setEditingCapture((prev) =>
                      prev
                        ? {
                            ...prev,
                            bareModifier: spec,
                            combo: "",
                          }
                        : prev,
                    )
                : undefined
            }
          />
          <Button
            type="button"
            size="icon-sm"
            aria-label="Save"
            disabled={
              isSaving ||
              (!editingCapture.combo && !editingCapture.bareModifier) ||
              (showRecordingCheckbox && verdict?.ok !== true)
            }
            onClick={saveEdit}
          >
            {isSaving ? <Spinner className="h-4 w-4" /> : <Check className="h-4 w-4" />}
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label="Cancel"
            disabled={isSaving}
            onClick={cancelEdit}
          >
            <X className="h-4 w-4" />
          </Button>
        </div>

        {refusal ? (
          <div role="alert" className="space-y-2 text-xs text-destructive">
            <p>{refusal.message}</p>
            {refusal.suggested ? (
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={() => {
                  setEditingCapture((prev) =>
                    prev ? { ...prev, combo: refusal.suggested ?? "", bareModifier: null } : prev,
                  );
                  setCaptureRevision((revision) => revision + 1);
                }}
              >
                Use {formatSuggestedShortcut(refusal.suggested)}
              </Button>
            ) : null}
          </div>
        ) : !editingCapture.bareModifier && (
          <p className="text-xs text-muted-foreground">
            Use a key combo, a function key, or a numpad/navigation key. A bare letter or number
            won&apos;t work — it would block typing.
          </p>
        )}
      </div>
    );
  }

  return (
    <div
      key={binding.id}
      className={
        pane
          ? "flex items-center justify-end gap-1"
          : "flex items-center justify-between gap-3 rounded-lg border border-border/70 bg-muted/20 px-2.5 py-2"
      }
    >
      <span aria-label={`${action.label} shortcut`}>
        <KeyCaps caps={bindingKeyCaps(binding)} />
      </span>
      <div className="flex items-center gap-1">
        {isSaving && <Spinner className="mr-1 h-4 w-4 text-muted-foreground" />}
        <Button
          ref={editRef}
          type="button"
          variant="ghost"
          size="icon-sm"
          aria-label="Edit"
          disabled={editingDisabled || isCapturing}
          onClick={() => startEditing(binding)}
        >
          <Pencil className="h-3.5 w-3.5" />
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          aria-label="Remove"
          className="text-muted-foreground hover:text-destructive"
          disabled={editingDisabled || isCapturing}
          onClick={() => void deleteBinding(binding.id)}
        >
          <Trash2 className="h-4 w-4" />
        </Button>
      </div>
    </div>
  );
}
