//! Pure native-menu presentation. Transcript previews exist only in menu labels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Action {
        id: String,
        label: String,
        enabled: bool,
        checked: Option<bool>,
        accelerator: Option<String>,
    },
    Submenu {
        id: String,
        label: String,
        items: Vec<Item>,
    },
    Separator,
}
#[derive(Default)]
pub struct Snapshot {
    pub windows: bool,
    pub engine: String,
    pub recording: Option<u64>,
    pub blocked: Option<String>,
    pub kept: Option<(String, Option<String>)>,
    pub kept_busy: bool,
    pub unsaved: Vec<(u64, bool)>,
    pub shortcut: String,
    pub polish: String,
    pub engines: Vec<(String, String, String, bool)>,
    pub mic: Option<String>,
    pub devices: Vec<String>,
    /// The OS default input, known only once microphone access is granted.
    pub default_mic: Option<String>,
    pub language: String,
    pub languages: Vec<(String, String)>,
    pub mode: crate::RecordingMode,
    /// A copyable dictation exists, so "Copy last dictation" is enabled.
    pub has_history: bool,
    /// Generation of a volatile pre-Polish copy fallback when available (for pill-off recovery).
    pub pre_polish_copy_generation: Option<u64>,
    pub updates: bool,
}
/// The input a dictation started now would open: the chosen device while it is
/// connected, otherwise the OS default.
pub fn mic_in_use(s: &Snapshot) -> Option<String> {
    s.mic
        .as_ref()
        .filter(|name| s.devices.contains(name))
        .or(s.default_mic.as_ref())
        .map(|name| crate::pill::context::mic_display_name(name))
}
const NAMED_DEFAULT_MIC: &str = "microphone:default";

fn named_mic_id(name: &str) -> String {
    match name {
        "default" => NAMED_DEFAULT_MIC.into(),
        _ => format!("microphone_{name}"),
    }
}

pub(super) fn microphone_choice(id: &str) -> Option<Option<&str>> {
    match id {
        "microphone_default" => Some(None),
        NAMED_DEFAULT_MIC => Some(Some("default")),
        _ => id
            .strip_prefix("microphone_")
            .filter(|name| !name.is_empty())
            .map(Some),
    }
}

fn action(id: &str, label: impl Into<String>) -> Item {
    Item::Action {
        id: id.into(),
        label: label.into(),
        enabled: true,
        checked: None,
        accelerator: None,
    }
}
fn check(id: &str, label: impl Into<String>, checked: bool) -> Item {
    let mut item = action(id, label);
    if let Item::Action { checked: value, .. } = &mut item {
        *value = Some(checked);
    }
    item
}
fn disabled(id: &str, label: impl Into<String>) -> Item {
    let mut item = action(id, label);
    if let Item::Action { enabled, .. } = &mut item {
        *enabled = false;
    }
    item
}
fn submenu(id: &str, label: impl Into<String>, items: Vec<Item>) -> Item {
    Item::Submenu {
        id: id.into(),
        label: label.into(),
        items,
    }
}
/// The tray shows eight common choices; the island scrolls the same complete model.
pub(super) fn language_options(s: &Snapshot) -> Vec<Item> {
    s.languages
        .iter()
        .map(|(code, name)| check(&format!("language_{code}"), name, code == &s.language))
        .collect()
}
pub fn recording_label(seconds: u64) -> String {
    format!("● Recording · {}:{:02}", seconds / 60, seconds % 60)
}
pub fn build(s: &Snapshot) -> Vec<Item> {
    let wording = |mac: &str, win: &str| {
        if s.windows {
            win.to_owned()
        } else {
            mac.to_owned()
        }
    };
    let location = if s.windows {
        "on this PC"
    } else {
        "on this Mac"
    };
    let status = if let Some(seconds) = s.recording {
        recording_label(seconds)
    } else if let Some(problem) = &s.blocked {
        format!("● {problem}")
    } else {
        format!("● Ready · {} · {location}", s.engine)
    };
    let mut items = vec![disabled("status", status)];
    if s.recording.is_none() && s.blocked.is_some() {
        items.push(action("fix", "Fix…"));
    }
    let toggle = if s.recording.is_some() {
        wording("Stop Dictation", "Stop dictation")
    } else {
        wording("Start Dictation", "Start dictation")
    };
    // Tauri accelerators register actions; label text avoids a second recording shortcut.
    let hint = if s.mode == crate::RecordingMode::Hybrid && s.recording.is_none() {
        "Tap or hold "
    } else {
        ""
    };
    items.push(action(
        "dictate",
        format!("{toggle}   {hint}{}", s.shortcut),
    ));
    if let Some((id, alternative)) = &s.kept {
        let label = wording("Retry Last Dictation", "Retry last dictation");
        let mut retry = action(
            &format!("retry_{id}"),
            alternative
                .as_ref()
                .map(|e| format!("{label} with {e}"))
                .unwrap_or(label),
        );
        if let Item::Action { enabled, .. } = &mut retry {
            *enabled = alternative.is_some() && !s.kept_busy;
        }
        items.push(retry);
        items.push(action(
            &format!("discard_{id}"),
            wording("Discard Last Recording", "Discard last recording"),
        ));
    }
    for &(generation, failed) in &s.unsaved {
        let name = wording("Unsaved Dictation", "Unsaved dictation");
        let copy = if failed {
            wording("Copy Failed — Try Again", "Copy failed — try again")
        } else {
            "Copy".into()
        };
        items.push(submenu(
            &format!("held_{generation}"),
            format!("{name} #{generation}"),
            vec![
                action(&format!("held_copy_{generation}"), copy),
                action(&format!("held_discard_{generation}"), "Discard"),
            ],
        ));
    }
    items.push(Item::Separator);
    let mut styles = ["Off", "Clean", "Writing", "Notes", "Message", "Code"]
        .into_iter()
        .map(|style| check(&format!("style_{style}"), style, s.polish == style))
        .collect::<Vec<_>>();
    styles.extend([
        Item::Separator,
        action("nav_polish", wording("Per-app Styles…", "Per-app styles…")),
    ]);
    items.push(submenu("polish", format!("Polish: {}", s.polish), styles));
    let mut engines = Vec::new();
    for (group, header) in [
        ("local", wording("On this Mac", "On this PC")),
        ("cloud", "Cloud".into()),
        ("network", "Network".into()),
    ] {
        engines.push(disabled(&format!("header_{group}"), header));
        engines.extend(
            s.engines
                .iter()
                .filter(|(_, _, kind, _)| kind == group)
                .map(|(id, name, _, selected)| check(&format!("model_{id}"), name, *selected)),
        );
    }
    engines.extend([
        Item::Separator,
        action(
            "nav_models",
            wording("Download More Models…", "Download more models…"),
        ),
    ]);
    items.push(submenu("models", format!("Engine: {}", s.engine), engines));
    let system = wording("System Default", "System default");
    let mut mics = vec![check(
        "microphone_default",
        match &s.default_mic {
            Some(name) => format!("{system} ({name})"),
            None => system.clone(),
        },
        s.mic.is_none(),
    )];
    mics.extend(
        s.devices
            .iter()
            .map(|name| check(&named_mic_id(name), name, s.mic.as_ref() == Some(name))),
    );
    if let Some(away) = s.mic.as_ref().filter(|name| !s.devices.contains(name)) {
        mics.push(Item::Action {
            id: named_mic_id(away),
            label: format!("{away} (not connected)"),
            enabled: false,
            checked: Some(true),
            accelerator: None,
        });
    }
    let mic = mic_in_use(s).unwrap_or(system);
    items.push(submenu("microphones", format!("Microphone: {mic}"), mics));
    let current_language = s
        .languages
        .iter()
        .find(|(code, _)| code == &s.language)
        .map(|(_, name)| name.as_str())
        .unwrap_or(&s.language);
    let mut languages = language_options(s).into_iter().take(8).collect::<Vec<_>>();
    if s.languages.len() > 8 {
        languages.push(action("nav_transcription", "More…"));
    }
    items.push(submenu(
        "languages",
        format!("Language: {current_language}"),
        languages,
    ));
    items.push(Item::Separator);
    let copy_label = wording("Copy Last Dictation", "Copy last dictation");
    items.push(if s.has_history {
        action("copy_last_transcription", copy_label)
    } else {
        disabled("copy_last_transcription", copy_label)
    });
    if s.pre_polish_copy_generation.is_some() {
        let pre_polish_label = wording("Copy Original", "Copy original");
        items.push(action("copy_last_pre_polish", pre_polish_label));
    }
    items.push(Item::Separator);
    items.push(action(
        "nav_home",
        wording("Open Voicetypr", "Open Voicetypr"),
    ));
    let mut settings = action("nav_settings", "Settings…");
    if let Item::Action { accelerator, .. } = &mut settings {
        *accelerator = Some("CmdOrCtrl+,".into());
    }
    items.push(settings);
    let updates_label = wording("Check for Updates…", "Check for updates…");
    items.push(if s.updates {
        action("check_updates", updates_label)
    } else {
        disabled("check_updates", updates_label)
    });
    items.push(Item::Separator);
    let mut quit = action("quit", "Quit Voicetypr");
    if !s.windows {
        if let Item::Action { accelerator, .. } = &mut quit {
            *accelerator = Some("Cmd+Q".into());
        }
    }
    items.push(quit);
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item<'a>(items: &'a [Item], needle: &str) -> &'a Item {
        items.iter().find(|item| matches!(item, Item::Action { id, .. } | Item::Submenu { id, .. } if id == needle)).unwrap()
    }
    fn label(item: &Item) -> &str {
        match item {
            Item::Action { label, .. } | Item::Submenu { label, .. } => label,
            Item::Separator => "",
        }
    }
    fn children(item: &Item) -> &[Item] {
        match item {
            Item::Submenu { items, .. } => items,
            _ => panic!("Expected submenu"),
        }
    }
    #[test]
    fn ready_platform_order_and_shortcut() {
        for windows in [false, true] {
            let s = Snapshot {
                windows,
                engine: "Parakeet TDT".into(),
                shortcut: if windows {
                    "Ctrl+Alt+Space"
                } else {
                    "⌥Space"
                }
                .into(),
                polish: "Clean".into(),
                updates: true,
                ..Default::default()
            };
            let items = build(&s);
            assert_eq!(
                label(&items[0]),
                format!(
                    "● Ready · Parakeet TDT · on this {}",
                    if windows { "PC" } else { "Mac" }
                )
            );
            assert!(label(item(&items, "dictate")).ends_with(&s.shortcut));
            let ids = items
                .iter()
                .filter_map(|i| match i {
                    Item::Action { id, .. } | Item::Submenu { id, .. } => Some(id.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                ids,
                [
                    "status",
                    "dictate",
                    "polish",
                    "models",
                    "microphones",
                    "languages",
                    "copy_last_transcription",
                    "nav_home",
                    "nav_settings",
                    "check_updates",
                    "quit"
                ]
            );
        }
    }
    #[test]
    fn lean_menu_has_no_removed_items_and_keeps_order_with_kept_clip() {
        let items = build(&Snapshot {
            blocked: Some("Microphone missing".into()),
            kept: Some(("clip".into(), Some("Whisper Tiny".into()))),
            has_history: true,
            updates: true,
            ..Default::default()
        });
        let ids = items
            .iter()
            .filter_map(|i| match i {
                Item::Action { id, .. } | Item::Submenu { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            ids,
            [
                "status",
                "fix",
                "dictate",
                "retry_clip",
                "discard_clip",
                "polish",
                "models",
                "microphones",
                "languages",
                "copy_last_transcription",
                "nav_home",
                "nav_settings",
                "check_updates",
                "quit"
            ]
        );
        for removed in [
            "live_preview",
            "recording_mode",
            "nav_file",
            "recent",
            "paste_last",
            "nav_insights",
            "nav_help",
        ] {
            assert!(!ids.contains(&removed));
        }
        assert!(matches!(
            item(&items, "copy_last_transcription"),
            Item::Action { enabled: true, .. }
        ));
        assert!(matches!(
            item(&build(&Snapshot::default()), "copy_last_transcription"),
            Item::Action { enabled: false, .. }
        ));
    }
    #[test]
    fn unsaved_dictation_actions_address_only_the_numbered_take() {
        for windows in [false, true] {
            let items = build(&Snapshot {
                windows,
                unsaved: vec![(42, false), (17, true)],
                ..Default::default()
            });
            let ready = item(&items, "held_42");
            assert!(label(ready).ends_with(" #42"));
            assert_eq!(label(item(children(ready), "held_copy_42")), "Copy");
            assert_eq!(label(item(children(ready), "held_discard_42")), "Discard");
            let failed = children(item(&items, "held_17"));
            let retry = label(item(failed, "held_copy_17"));
            assert!(retry.to_lowercase().contains("try again"));
            assert_eq!(label(item(failed, "held_discard_17")), "Discard");
        }
    }

    #[test]
    fn recording_has_stop_and_clock_without_fix() {
        let s = Snapshot {
            recording: Some(7),
            blocked: Some("Mic busy".into()),
            ..Default::default()
        };
        let items = build(&s);
        assert_eq!(label(&items[0]), "● Recording · 0:07");
        assert!(label(item(&items, "dictate")).starts_with("Stop Dictation"));
        assert!(!items
            .iter()
            .any(|i| matches!(i, Item::Action { id, .. } if id == "fix")));
        assert_eq!(recording_label(67), "● Recording · 1:07");
    }
    #[test]
    fn blocked_and_kept_are_keyboard_actions() {
        let s = Snapshot {
            blocked: Some("Microphone missing".into()),
            kept: Some(("opaque".into(), Some("Whisper Tiny".into()))),
            ..Default::default()
        };
        let items = build(&s);
        assert_eq!(label(&items[0]), "● Microphone missing");
        assert_eq!(label(&items[1]), "Fix…");
        assert_eq!(
            label(item(&items, "retry_opaque")),
            "Retry Last Dictation with Whisper Tiny"
        );
        assert_eq!(
            label(item(&items, "discard_opaque")),
            "Discard Last Recording"
        );
    }
    #[test]
    fn the_microphone_menu_names_the_input_a_dictation_would_use() {
        let mut s = Snapshot {
            devices: vec![
                "Wireless Microphone".into(),
                "MacBook Pro Microphone".into(),
            ],
            default_mic: Some("MacBook Pro Microphone".into()),
            ..Snapshot::default()
        };
        let items = build(&s);
        let mics = item(&items, "microphones");
        assert_eq!(label(mics), "Microphone: MacBook Pro Microphone");
        assert_eq!(
            label(item(children(mics), "microphone_default")),
            "System Default (MacBook Pro Microphone)"
        );

        s.default_mic = Some("Wireless Microphone".into());
        assert_eq!(
            label(item(&build(&s), "microphones")),
            "Microphone: Wireless Microphone"
        );

        s.mic = Some("AirPods Pro".into());
        let items = build(&s);
        let mics = item(&items, "microphones");
        assert_eq!(label(mics), "Microphone: Wireless Microphone");
        assert!(matches!(
            item(children(mics), "microphone_AirPods Pro"),
            Item::Action { label, enabled: false, checked: Some(true), .. } if label == "AirPods Pro (not connected)"
        ));

        s.devices.push("AirPods Pro".into());
        assert_eq!(
            label(item(&build(&s), "microphones")),
            "Microphone: AirPods Pro"
        );
    }
    #[test]
    fn no_models_still_has_download_and_system_mic() {
        let items = build(&Snapshot::default());
        assert!(matches!(
            item(children(item(&items, "models")), "nav_models"),
            Item::Action { enabled: true, .. }
        ));
        assert!(matches!(
            item(children(item(&items, "microphones")), "microphone_default"),
            Item::Action {
                checked: Some(true),
                ..
            }
        ));
    }
    #[test]
    fn groups_remote_and_cloud_in_engine_menu() {
        let s = Snapshot {
            engines: vec![
                ("tiny".into(), "Whisper Tiny".into(), "local".into(), false),
                ("soniox".into(), "Soniox".into(), "cloud".into(), false),
                (
                    "remote_lan".into(),
                    "Studio · Parakeet TDT".into(),
                    "network".into(),
                    true,
                ),
            ],
            ..Default::default()
        };
        let items = build(&s);
        let engines = children(item(&items, "models"));
        assert!(matches!(
            item(engines, "header_network"),
            Item::Action { enabled: false, .. }
        ));
        assert!(matches!(
            item(engines, "model_remote_lan"),
            Item::Action {
                checked: Some(true),
                ..
            }
        ));
    }
    #[test]
    fn many_languages_caps_at_eight_and_links_to_transcription() {
        let s = Snapshot {
            language: "3".into(),
            languages: (0..12)
                .map(|n| (n.to_string(), format!("Language {n}")))
                .collect(),
            ..Default::default()
        };
        let items = build(&s);
        let languages = children(item(&items, "languages"));
        assert_eq!(languages.len(), 9);
        assert!(matches!(
            item(languages, "language_3"),
            Item::Action {
                checked: Some(true),
                ..
            }
        ));
        assert_eq!(label(languages.last().unwrap()), "More…");
    }
}

#[cfg(test)]
mod busy_tests {
    use super::*;
    #[test]
    fn busy_kept_clip_keeps_discard_accessible() {
        let items = build(&Snapshot {
            kept: Some(("clip".into(), Some("Whisper Tiny".into()))),
            kept_busy: true,
            ..Default::default()
        });
        assert!(items
            .iter()
            .any(|i| matches!(i, Item::Action { id, enabled: false, .. } if id == "retry_clip")));
        assert!(items
            .iter()
            .any(|i| matches!(i, Item::Action { id, enabled: true, .. } if id == "discard_clip")));
    }
}
