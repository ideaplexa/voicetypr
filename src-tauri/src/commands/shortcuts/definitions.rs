use super::model::{ShortcutAction, ShortcutActionDefinition, ShortcutTrigger};

#[tauri::command]
pub fn list_shortcut_actions() -> Vec<ShortcutActionDefinition> {
    shortcut_action_definitions()
}

pub(super) fn shortcut_action_definitions() -> Vec<ShortcutActionDefinition> {
    vec![
        ShortcutActionDefinition {
            action: ShortcutAction::ToggleRecording,
            label: "Toggle recording",
            description: "Start or stop recording with one press.",
            section: "Recording",
            recommended_trigger: ShortcutTrigger::Pressed,
            allows_single_key: true,
        },
        ShortcutActionDefinition {
            action: ShortcutAction::HoldToRecord,
            label: "Hold to record",
            description: "Record while the shortcut is held.",
            section: "Recording",
            recommended_trigger: ShortcutTrigger::Hold,
            allows_single_key: true,
        },
        ShortcutActionDefinition {
            action: ShortcutAction::CommandMode,
            label: "Command Mode",
            description: "Edit selected text or generate new text with your own AI provider.",
            section: "Recording",
            recommended_trigger: ShortcutTrigger::Pressed,
            allows_single_key: false,
        },
        ShortcutActionDefinition {
            action: ShortcutAction::DictateAndSend,
            label: "Dictate and send",
            description: "Start or stop a dictation that presses Enter after pasting.",
            section: "Recording",
            recommended_trigger: ShortcutTrigger::Pressed,
            allows_single_key: true,
        },
        ShortcutActionDefinition {
            action: ShortcutAction::CancelRecording,
            label: "Cancel dictation",
            description: "Cancel the current recording.",
            section: "Recording",
            recommended_trigger: ShortcutTrigger::Pressed,
            allows_single_key: true,
        },
        ShortcutActionDefinition {
            action: ShortcutAction::CopyLastTranscription,
            label: "Copy last transcript",
            description: "Copy the latest finished transcription to the clipboard.",
            section: "History",
            recommended_trigger: ShortcutTrigger::Pressed,
            allows_single_key: true,
        },
        ShortcutActionDefinition {
            action: ShortcutAction::PasteLastTranscription,
            label: "Paste last transcript",
            description: "Paste the latest finished transcription into the active app.",
            section: "History",
            recommended_trigger: ShortcutTrigger::Pressed,
            allows_single_key: true,
        },
        ShortcutActionDefinition {
            action: ShortcutAction::ToggleAiFormatting,
            label: "Polish on / off",
            description: "Turn Polish on or off.",
            section: "Polish",
            recommended_trigger: ShortcutTrigger::Pressed,
            allows_single_key: true,
        },
        ShortcutActionDefinition {
            action: ShortcutAction::UndoPolish,
            label: "Undo last AI or voice edit",
            description: "Restore the text from before Polish or a voice deletion.",
            section: "Polish",
            recommended_trigger: ShortcutTrigger::Pressed,
            allows_single_key: true,
        },
        ShortcutActionDefinition {
            action: ShortcutAction::OpenDashboard,
            label: "Open Voicetypr",
            description: "Open the Voicetypr main window.",
            section: "App",
            recommended_trigger: ShortcutTrigger::Pressed,
            allows_single_key: true,
        },
    ]
}
