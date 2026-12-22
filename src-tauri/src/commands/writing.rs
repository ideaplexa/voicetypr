use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DictionaryPackInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub languages: Vec<&'static str>,
    pub term_count: usize,
}

#[tauri::command]
pub fn list_dictionary_packs() -> Vec<DictionaryPackInfo> {
    transcript_text::packs::dictionary_pack_metadata()
        .into_iter()
        .map(|pack| DictionaryPackInfo {
            id: pack.id,
            name: pack.name,
            description: pack.description,
            languages: pack.languages.to_vec(),
            term_count: pack.term_count,
        })
        .collect()
}

const CURATED_TARGET_APPS: &[&str] = &[
    "Slack",
    "Discord",
    "Messages",
    "Mail",
    "Notion",
    "Linear",
    "Cursor",
    "VS Code",
    "Terminal",
    "Ghostty",
    "Claude",
    "ChatGPT",
    "T3 Code",
    "Google Chrome",
    "Arc",
    "Safari",
];

fn merge_target_apps(discovered: Vec<String>) -> Vec<String> {
    let mut merged = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for name in discovered
        .into_iter()
        .chain(CURATED_TARGET_APPS.iter().map(|name| (*name).to_string()))
    {
        let clean = name.trim();
        if clean.is_empty()
            || clean.chars().any(char::is_control)
            || !seen.insert(clean.to_lowercase())
        {
            continue;
        }
        merged.push(clean.chars().take(120).collect::<String>());
        if merged.len() == 100 {
            break;
        }
    }
    merged
}

#[cfg(target_os = "macos")]
fn running_target_apps() -> Vec<String> {
    use objc2_app_kit::{NSApplicationActivationPolicy, NSWorkspace};
    let mut names = NSWorkspace::sharedWorkspace()
        .runningApplications()
        .iter()
        .filter(|app| app.activationPolicy() == NSApplicationActivationPolicy::Regular)
        .filter_map(|app| app.localizedName().map(|name| name.to_string()))
        .collect::<Vec<_>>();
    names.sort_unstable();
    names
}

#[cfg(target_os = "windows")]
fn running_target_apps() -> Vec<String> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );
    let mut names = system
        .processes()
        .values()
        .filter_map(|process| {
            let path = process.exe()?.to_string_lossy().to_lowercase();
            if path.contains("\\windows\\")
                || path.contains("\\program files\\windowsapps\\")
                || process
                    .name()
                    .to_str()?
                    .to_lowercase()
                    .ends_with("helper.exe")
            {
                return None;
            }
            let file = process.exe()?.file_name()?.to_str()?;
            let stem = file
                .rsplit_once('.')
                .map(|(stem, _)| stem)
                .unwrap_or(file)
                .trim();
            (!stem.is_empty()).then(|| canonical_windows_app_name(stem))
        })
        .collect::<Vec<_>>();
    names.sort_unstable();
    names
}

#[cfg(target_os = "windows")]
fn canonical_windows_app_name(stem: &str) -> String {
    match stem.to_ascii_lowercase().as_str() {
        "chrome" => "Google Chrome".into(),
        "msedge" => "Microsoft Edge".into(),
        "firefox" => "Firefox".into(),
        "brave" => "Brave".into(),
        "code" => "VS Code".into(),
        "windowsterminal" => "Windows Terminal".into(),
        "wezterm-gui" => "WezTerm".into(),
        _ => stem.into(),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn running_target_apps() -> Vec<String> {
    Vec::new()
}

/// Clean display names for the app-or-website target pickers. Running apps are
/// enumerated through OS process metadata only: never window titles, browser
/// URLs, paths, documents, or contents. Paths stay local to the OS query and
/// are discarded before the curated fallback list is returned.
#[tauri::command]
pub async fn list_target_apps() -> Result<Vec<String>, String> {
    tokio::task::spawn_blocking(|| merge_target_apps(running_target_apps()))
        .await
        .map_err(|error| format!("Failed to list running apps: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_command_metadata_is_read_only_catalog_data() {
        let packs = list_dictionary_packs();
        assert_eq!(packs.len(), 5);
        assert_eq!(packs[0].id, "legal-de");
        assert!(packs.iter().all(|pack| pack.term_count > 0
            && !pack.name.is_empty()
            && !pack.description.is_empty()
            && !pack.languages.is_empty()));
        assert!(packs.iter().all(|pack| pack.term_count <= 500));
    }

    #[test]
    fn target_apps_are_clean_deduped_bounded_and_have_a_curated_fallback() {
        let names = merge_target_apps(vec![
            "Slack".into(),
            " slack ".into(),
            "Bad\u{7}".into(),
            " ".into(),
        ]);
        assert_eq!(names.iter().filter(|name| *name == "Slack").count(), 1);
        assert!(names.contains(&"T3 Code".to_string()));
        assert!(names.contains(&"Google Chrome".to_string()));
        assert!(names.iter().all(|name| !name.chars().any(char::is_control)));
    }
}
