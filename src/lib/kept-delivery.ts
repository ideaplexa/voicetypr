import type { DeliveryIssue } from "@/types/island-events";

export const deliveryFeedback = {
  busy: ["Another paste is in progress", "Text saved in History", "Retry"],
  target: ["No active text field", "Select a field, then retry", "Retry"],
  paste: ["Couldn't paste", "Text saved in History", "Retry"],
  copy: ["Couldn't copy", "Text saved in History", "Retry"],
  unsaved: ["Couldn't deliver or save", "Recording kept", "Retry"],
  save: ["Couldn't save to History", "Retry saves without pasting", "Save"],
  check: ["Check the destination", "Text in History · Don't paste twice", "History"],
  check_save: ["Check before pasting again", "History failed · Save won't paste", "Save"],
  transcribe_for_history: ["Check before pasting again", "Transcribe for History only", "Transcribe again"],
  settings: ["Couldn't read settings", "Recording kept", "Retry"],
  storage: ["Paste paused", "Text in History · Check storage", "Retry"],
} satisfies Record<DeliveryIssue, [string, string, string]>;

export function deliveryError(error: unknown): string | undefined {
  switch (error) {
    case "The original source isn’t available. Reconnect it or choose an on-device model.": return error;
    case "Check the destination; History failed and the recording expired": return "Check before pasting. History failed and the recording expired.";
    case "History failed and the recording expired": return "History failed and the recording expired.";
    case "Check the destination; History failed": return "Check before pasting. Then save it from History.";
    case "Text delivery failed": return "Couldn't deliver the text. Retry in History.";
    case "Could not save to History": return "Couldn't save to History. Retry won't paste again.";
    case "Text delivery failed; audio no longer available": return "Couldn't deliver the text. The recording expired.";
    case "Check the destination before pasting again": return "Check the destination before pasting again.";
  }
}
