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
/// Where the selected engine turns speech into text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum EngineLocation {
    #[default]
    ThisComputer,
    Cloud,
    /// Another Voicetypr on the network, by the name the user knows it by.
    Remote(String),
}
#[derive(Default)]
pub struct Snapshot {
    pub windows: bool,
    pub engine: String,
    pub location: EngineLocation,
    pub recording: Option<u64>,
    /// The licence is still being checked and nothing else stands in the way.
    pub checking: bool,
    pub blocked: Option<String>,
    pub kept: Option<(String, Option<String>)>,
    pub kept_busy: bool,
    pub unsaved: Vec<(u64, bool)>,
    pub shortcut: String,
    pub polish: String,
    /// Polish is on, but its provider has no usable key or model right now.
    pub polish_needs_setup: bool,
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
/// The tray shows the active language and seven more; the island scrolls the same complete model.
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
    let location = match &s.location {
        EngineLocation::ThisComputer => wording("on this Mac", "on this PC"),
        EngineLocation::Cloud => "cloud".into(),
        EngineLocation::Remote(name) => format!("on {name}"),
    };
    let status = if let Some(seconds) = s.recording {
        recording_label(seconds)
    } else if let Some(problem) = &s.blocked {
        format!("● {problem}")
    } else if s.checking {
        "● Checking your license…".into()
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
            *enabled = !s.kept_busy;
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
    let polish = if s.polish_needs_setup {
        wording("Needs Setup", "Needs setup")
    } else {
        s.polish.clone()
    };
    items.push(submenu("polish", format!("Polish: {polish}"), styles));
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
    // The active language leads, so the short list always shows it.
    let (active, others): (Vec<_>, Vec<_>) = language_options(s)
        .into_iter()
        .partition(|item| matches!(item, Item::Action { checked, .. } if *checked == Some(true)));
    let mut languages = active.into_iter().chain(others).take(8).collect::<Vec<_>>();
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
#[path = "model_tests.rs"]
mod tests;
