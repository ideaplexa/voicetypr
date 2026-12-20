use super::*;

#[test]
fn undo_polish_round_trips_under_polish() {
    let action = ShortcutAction::UndoPolish;
    assert_eq!(action.as_str(), "undo_polish");
    assert_eq!(
        ShortcutAction::from_persisted_action(action.as_str()),
        action
    );
    let row = list_shortcut_actions()
        .into_iter()
        .find(|r| r.action == action)
        .unwrap();
    assert_eq!(row.section, "Polish");
    assert_eq!(row.recommended_trigger, ShortcutTrigger::Pressed);
}

#[test]
fn dictate_and_send_is_a_listed_recording_shortcut_that_saves_and_loads() {
    let row = list_shortcut_actions()
        .into_iter()
        .find(|row| row.action == ShortcutAction::DictateAndSend)
        .expect("the shortcut list offers Dictate and send");
    assert_eq!(row.label, "Dictate and send");
    assert_eq!(row.section, "Recording");
    assert_eq!(row.recommended_trigger, ShortcutTrigger::Pressed);
    let stored = ShortcutAction::DictateAndSend.as_str();
    assert_eq!(
        ShortcutAction::from_persisted_action(stored),
        ShortcutAction::DictateAndSend
    );
}
