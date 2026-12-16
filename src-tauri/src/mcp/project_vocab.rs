use std::collections::HashSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use once_cell::sync::Lazy;
use regex::Regex;

pub(crate) const DEFAULT_MAX_TERMS: usize = 100;
pub(crate) const HARD_MAX_TERMS: usize = 200;
const MANIFEST_CAP_BYTES: u64 = 256 * 1024;
const README_CAP_BYTES: u64 = 32 * 1024;
const MAX_WORKSPACE_MEMBERS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct ProjectVocabulary {
    pub project_root: String,
    pub sources: Vec<String>,
    pub terms: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManifestKind {
    PackageJson,
    CargoToml,
    PyprojectToml,
    GoMod,
    Readme,
}

impl ManifestKind {
    fn file_name(self) -> &'static str {
        match self {
            Self::PackageJson => "package.json",
            Self::CargoToml => "Cargo.toml",
            Self::PyprojectToml => "pyproject.toml",
            Self::GoMod => "go.mod",
            Self::Readme => "README.md",
        }
    }
}

pub(crate) fn extract_project_vocabulary(
    project_root: &str,
    max_terms: usize,
) -> Result<ProjectVocabulary, String> {
    let root = Path::new(project_root)
        .canonicalize()
        .map_err(|_| "project_root does not exist or cannot be read".to_string())?;
    if !root.is_dir() {
        return Err("project_root must be a directory".to_string());
    }
    let max_terms = max_terms.clamp(1, HARD_MAX_TERMS);
    let mut raw_terms = Vec::new();
    let mut sources = Vec::new();
    let mut cargo_workspaces = Vec::new();
    let mut package_workspaces = Vec::new();

    for kind in [
        ManifestKind::PackageJson,
        ManifestKind::CargoToml,
        ManifestKind::PyprojectToml,
        ManifestKind::GoMod,
        ManifestKind::Readme,
    ] {
        let rel = kind.file_name();
        let Some((source, text)) = read_manifest(&root, Path::new(rel), kind) else {
            continue;
        };
        sources.push(source);
        match kind {
            ManifestKind::PackageJson => {
                let parsed = parse_package_json(&text);
                raw_terms.extend(parsed.terms);
                package_workspaces.extend(parsed.workspaces);
            }
            ManifestKind::CargoToml => {
                let parsed = parse_cargo_toml(&text);
                raw_terms.extend(parsed.terms);
                cargo_workspaces.extend(parsed.members);
            }
            ManifestKind::PyprojectToml => raw_terms.extend(parse_pyproject_toml(&text)),
            ManifestKind::GoMod => raw_terms.extend(parse_go_mod(&text)),
            ManifestKind::Readme => raw_terms.extend(parse_readme_terms(&text)),
        }
    }

    for (pattern, kind) in cargo_workspaces
        .into_iter()
        .map(|member| (member, ManifestKind::CargoToml))
        .chain(
            package_workspaces
                .into_iter()
                .map(|member| (member, ManifestKind::PackageJson)),
        )
        .take(MAX_WORKSPACE_MEMBERS)
    {
        for (rel, path) in workspace_manifest_candidates(&root, &pattern, kind)
            .into_iter()
            .take(MAX_WORKSPACE_MEMBERS)
        {
            let Some((source, text)) = read_manifest(&root, &rel, kind) else {
                continue;
            };
            debug_assert_eq!(source, rel.to_string_lossy().replace('\\', "/"));
            let _ = path;
            if !sources.contains(&source) {
                sources.push(source);
            }
            match kind {
                ManifestKind::CargoToml => raw_terms.extend(parse_cargo_toml(&text).terms),
                ManifestKind::PackageJson => raw_terms.extend(parse_package_json(&text).terms),
                _ => unreachable!("workspace manifests are package or cargo manifests"),
            }
        }
    }

    Ok(ProjectVocabulary {
        project_root: root.to_string_lossy().into_owned(),
        sources,
        terms: finalize_terms(raw_terms, max_terms),
    })
}

struct ParsedManifest {
    terms: Vec<String>,
    workspaces: Vec<String>,
}

struct ParsedCargo {
    terms: Vec<String>,
    members: Vec<String>,
}

const MAX_WORKSPACE_SCAN: usize = 512;

fn read_manifest(root: &Path, rel: &Path, kind: ManifestKind) -> Option<(String, String)> {
    let (cap, truncate) = match kind {
        ManifestKind::Readme => (README_CAP_BYTES, true),
        _ => (MANIFEST_CAP_BYTES, false),
    };
    let bytes = read_confined_manifest(root, rel, kind.file_name(), cap, truncate)?;
    let text = match kind {
        ManifestKind::Readme => String::from_utf8_lossy(&bytes).into_owned(),
        _ => String::from_utf8(bytes).ok()?,
    };
    Some((rel.to_string_lossy().replace('\\', "/"), text))
}

fn read_confined_manifest(
    root: &Path,
    rel: &Path,
    expected_file_name: &str,
    cap: u64,
    truncate: bool,
) -> Option<Vec<u8>> {
    let canonical = confined_manifest_path(root, rel, expected_file_name)?;
    let checked = std::fs::symlink_metadata(&canonical).ok()?;
    if !checked.is_file() {
        return None;
    }

    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(&canonical).ok()?;
    let opened = file.metadata().ok()?;
    if !opened.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened.dev() != checked.dev() || opened.ino() != checked.ino() {
            return None;
        }
    }
    // Re-check canonical confinement after open to narrow concurrent path swaps.
    let after = root.join(rel).canonicalize().ok()?;
    if after != canonical || !after.starts_with(root) {
        return None;
    }
    if !truncate && opened.len() > cap {
        return None;
    }

    let mut bytes = Vec::new();
    file.take(cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > cap {
        if !truncate {
            return None;
        }
        bytes.truncate(cap as usize);
    }
    Some(bytes)
}

fn confined_manifest_path(root: &Path, rel: &Path, expected_file_name: &str) -> Option<PathBuf> {
    if !relative_path_is_safe(rel) {
        return None;
    }
    let candidate = root.join(rel);
    std::fs::symlink_metadata(&candidate).ok()?;
    let canonical = candidate.canonicalize().ok()?;
    if !canonical.starts_with(root) || !canonical.is_file() {
        return None;
    }
    // A symlink inside the project may point at another copy of the same manifest
    // kind, never at an arbitrary filename such as a secret or lockfile.
    if canonical.file_name()?.to_str()? != expected_file_name {
        return None;
    }
    Some(canonical)
}

fn relative_path_is_safe(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
}

fn workspace_manifest_candidates(
    root: &Path,
    pattern: &str,
    kind: ManifestKind,
) -> Vec<(PathBuf, PathBuf)> {
    let clean = pattern.trim().trim_matches('/');
    if clean.is_empty() || clean == "." {
        return Vec::new();
    }
    if let Some(parent) = clean.strip_suffix("/*") {
        let parent_rel = Path::new(parent);
        if !relative_path_is_safe(parent_rel) {
            return Vec::new();
        }
        let Some(parent_path) = confined_directory(root, parent_rel) else {
            return Vec::new();
        };
        let Ok(mut entries) = std::fs::read_dir(parent_path).map(|entries| {
            entries
                .take(MAX_WORKSPACE_SCAN)
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .collect::<Vec<_>>()
        }) else {
            return Vec::new();
        };
        entries.sort();
        return entries
            .into_iter()
            .take(MAX_WORKSPACE_MEMBERS)
            .filter_map(|member_path| {
                let member_name = member_path.file_name()?.to_str()?;
                let rel = parent_rel.join(member_name).join(kind.file_name());
                confined_manifest_path(root, &rel, kind.file_name()).map(|path| (rel, path))
            })
            .collect();
    }
    let rel = Path::new(clean).join(kind.file_name());
    confined_manifest_path(root, &rel, kind.file_name())
        .map(|path| (rel, path))
        .into_iter()
        .collect()
}

fn confined_directory(root: &Path, rel: &Path) -> Option<PathBuf> {
    if !relative_path_is_safe(rel) {
        return None;
    }
    let canonical = root.join(rel).canonicalize().ok()?;
    (canonical.starts_with(root) && canonical.is_dir()).then_some(canonical)
}

fn parse_package_json(text: &str) -> ParsedManifest {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return ParsedManifest {
            terms: Vec::new(),
            workspaces: Vec::new(),
        };
    };
    let mut terms = Vec::new();
    if let Some(name) = value.get("name").and_then(|value| value.as_str()) {
        push_package_term(&mut terms, name);
    }
    for section in ["dependencies", "devDependencies", "peerDependencies"] {
        if let Some(dependencies) = value.get(section).and_then(|value| value.as_object()) {
            for name in dependencies.keys() {
                push_package_term(&mut terms, name);
            }
        }
    }
    if let Some(scripts) = value.get("scripts").and_then(|value| value.as_object()) {
        for name in scripts.keys() {
            if !is_trivial_script(name) {
                terms.push(name.clone());
            }
        }
    }
    let mut workspaces = Vec::new();
    match value.get("workspaces") {
        Some(serde_json::Value::Array(entries)) => workspaces.extend(
            entries
                .iter()
                .filter_map(|entry| entry.as_str().map(str::to_string)),
        ),
        Some(serde_json::Value::Object(object)) => {
            if let Some(entries) = object.get("packages").and_then(|value| value.as_array()) {
                workspaces.extend(
                    entries
                        .iter()
                        .filter_map(|entry| entry.as_str().map(str::to_string)),
                );
            }
        }
        _ => {}
    }
    ParsedManifest { terms, workspaces }
}

fn parse_cargo_toml(text: &str) -> ParsedCargo {
    let mut terms = Vec::new();
    let mut section = String::new();
    for line in text.lines() {
        let line = strip_toml_comment(line).trim();
        if line.starts_with('[') && line.ends_with(']') {
            section = line.trim_matches(&['[', ']'][..]).trim().to_string();
            continue;
        }
        match section.as_str() {
            "package" if line.starts_with("name") => {
                if let Some(name) = toml_string_value(line) {
                    terms.push(name);
                }
            }
            "dependencies" | "dev-dependencies" | "workspace.dependencies" => {
                if let Some(name) = toml_dependency_key(line) {
                    terms.push(name);
                }
            }
            _ => {}
        }
    }
    let members = toml_array_values(text, "members");
    ParsedCargo { terms, members }
}

fn parse_pyproject_toml(text: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut in_project = false;
    for line in text.lines() {
        let line = strip_toml_comment(line).trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_project = line == "[project]";
            continue;
        }
        if in_project && line.starts_with("name") {
            if let Some(name) = toml_string_value(line) {
                terms.push(name);
            }
        }
    }
    for requirement in toml_array_values(text, "dependencies") {
        if let Some(name) = python_requirement_name(&requirement) {
            terms.push(name);
        }
    }
    terms
}

fn parse_go_mod(text: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut in_require_block = false;
    for line in text.lines() {
        let line = line.split("//").next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        if let Some(module) = line.strip_prefix("module ") {
            if let Some(name) = module.split_whitespace().next().and_then(path_basename) {
                terms.push(name.to_string());
            }
            continue;
        }
        if line == "require (" {
            in_require_block = true;
            continue;
        }
        if in_require_block && line == ")" {
            in_require_block = false;
            continue;
        }
        let requirement = if in_require_block {
            line.split_whitespace().next()
        } else {
            line.strip_prefix("require ")
                .and_then(|rest| rest.split_whitespace().next())
        };
        if let Some(module) = requirement {
            if let Some(name) = path_basename(module) {
                terms.push(name.to_string());
            }
        }
    }
    terms
}

fn parse_readme_terms(text: &str) -> Vec<String> {
    static BACKTICK: Lazy<Regex> = Lazy::new(|| Regex::new(r"`([^`\n]{2,120})`").unwrap());
    static WORD: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[A-Za-z][A-Za-z0-9_-]*\b").unwrap());
    let mut terms = Vec::new();
    for capture in BACKTICK.captures_iter(text) {
        if let Some(identifier) = capture.get(1) {
            terms.push(identifier.as_str().to_string());
        }
    }
    for line in text.lines() {
        let heading = line.trim_start();
        if !heading.starts_with('#') {
            continue;
        }
        let heading = heading.trim_start_matches('#').trim();
        for word in WORD.find_iter(heading) {
            let word = word.as_str();
            if looks_technical_heading_token(word) {
                terms.push(word.to_string());
            }
        }
    }
    terms
}

fn strip_toml_comment(line: &str) -> &str {
    line.split('#').next().unwrap_or_default()
}

fn toml_string_value(line: &str) -> Option<String> {
    static STRING_VALUE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r#"^\s*[^=]+=\s*"([^"]+)""#).unwrap());
    STRING_VALUE
        .captures(line)
        .and_then(|captures| captures.get(1))
        .map(|value| value.as_str().to_string())
}

fn toml_dependency_key(line: &str) -> Option<String> {
    let (key, _) = line.split_once('=')?;
    let key = key.trim().trim_matches('"').trim_matches('\'');
    (!key.is_empty() && !key.contains('.')).then(|| key.to_string())
}

fn toml_array_values(text: &str, key: &str) -> Vec<String> {
    static QUOTED: Lazy<Regex> = Lazy::new(|| Regex::new(r#""([^"\n]+)""#).unwrap());
    let pattern = format!(r"(?ms)^\s*{}\s*=\s*\[(.*?)\]", regex::escape(key));
    let Ok(array) = Regex::new(&pattern) else {
        return Vec::new();
    };
    array
        .captures(text)
        .and_then(|captures| captures.get(1))
        .map(|body| {
            QUOTED
                .captures_iter(body.as_str())
                .filter_map(|capture| capture.get(1))
                .map(|value| value.as_str().to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn python_requirement_name(requirement: &str) -> Option<String> {
    let requirement = requirement.trim();
    let end = requirement
        .char_indices()
        .find(|(_, ch)| matches!(ch, '[' | ';' | '<' | '>' | '=' | '!' | '~' | ' '))
        .map(|(index, _)| index)
        .unwrap_or(requirement.len());
    let name = requirement[..end].trim();
    (!name.is_empty()).then(|| name.to_string())
}

fn path_basename(value: &str) -> Option<&str> {
    value
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|part| !part.is_empty() && *part != "." && *part != "..")
}

fn push_package_term(terms: &mut Vec<String>, package: &str) {
    let package = package.trim();
    let unscoped = package
        .strip_prefix('@')
        .and_then(|scoped| scoped.rsplit('/').next())
        .unwrap_or(package);
    terms.push(unscoped.to_string());
}

fn is_trivial_script(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "build" | "test" | "dev" | "start" | "install" | "clean" | "lint"
    )
}

fn looks_technical_heading_token(word: &str) -> bool {
    if word.eq_ignore_ascii_case("http")
        || word.eq_ignore_ascii_case("https")
        || word.eq_ignore_ascii_case("www")
    {
        return false;
    }
    let letters: Vec<char> = word.chars().collect();
    let uppercase = letters.iter().filter(|ch| ch.is_ascii_uppercase()).count();
    let has_digit = letters.iter().any(|ch| ch.is_ascii_digit());
    word.contains('-')
        || word.contains('_')
        || has_digit
        || (uppercase > 1 && letters.len() >= 3)
        || (letters.first().is_some_and(|ch| ch.is_ascii_uppercase()) && uppercase > 1)
        || letters.iter().skip(1).any(|ch| ch.is_ascii_uppercase())
        || (letters.first().is_some_and(|ch| ch.is_ascii_uppercase())
            && word.len() >= 4
            && word.chars().all(|ch| ch.is_ascii_alphabetic())
            && !matches!(
                word.to_ascii_lowercase().as_str(),
                "getting"
                    | "started"
                    | "architecture"
                    | "overview"
                    | "usage"
                    | "installation"
                    | "introduction"
                    | "guide"
                    | "contributing"
                    | "license"
                    | "examples"
            ))
}

fn finalize_terms(raw_terms: Vec<String>, max_terms: usize) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut terms = Vec::new();
    for raw in raw_terms {
        let Some(term) = clean_term(&raw) else {
            continue;
        };
        if seen.insert(term.to_lowercase()) {
            terms.push(term);
            if terms.len() >= max_terms {
                break;
            }
        }
    }
    terms
}

fn clean_term(raw: &str) -> Option<String> {
    let term = raw
        .trim()
        .trim_matches(|ch: char| matches!(ch, '`' | '\'' | '"' | ',' | ';' | ':'))
        .trim();
    if term.len() < 3 || term.len() > 80 {
        return None;
    }
    if term.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        || term.contains('/')
        || term.contains('\\')
        || term.contains('@')
        || term.contains("://")
    {
        return None;
    }
    if !term.chars().any(|ch| ch.is_alphabetic()) {
        return None;
    }
    if !term
        .chars()
        .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.' | '+' | ':'))
    {
        return None;
    }
    let lower = term.to_lowercase();
    if matches!(
        lower.as_str(),
        "the"
            | "and"
            | "for"
            | "with"
            | "from"
            | "build"
            | "test"
            | "dev"
            | "start"
            | "install"
            | "clean"
            | "lint"
            | "src"
            | "main"
            | "index"
            | "http"
            | "https"
            | "www"
            | "readme"
            | "package"
            | "project"
            | "workspace"
            | "module"
    ) {
        return None;
    }
    if lower.contains("secret")
        || lower.contains("password")
        || lower.contains("credential")
        || lower == "token"
        || lower == "api_key"
        || lower == "apikey"
        || lower == "private_key"
    {
        return None;
    }
    if looks_like_hash_or_token(term) {
        return None;
    }
    Some(term.to_string())
}

fn looks_like_hash_or_token(term: &str) -> bool {
    let lower = term.to_ascii_lowercase();
    if lower.starts_with("sk-")
        || lower.starts_with("pk-")
        || lower.starts_with("xox")
        || lower.starts_with("ghp_")
        || lower.starts_with("github_pat_")
        || lower.starts_with("npm_")
        || term.starts_with("AKIA")
    {
        return true;
    }
    let alphanumeric = term.chars().filter(|ch| ch.is_ascii_alphanumeric()).count();
    if term.len() >= 16
        && alphanumeric == term.len()
        && term.chars().all(|ch| ch.is_ascii_hexdigit())
        && term.chars().any(|ch| ch.is_ascii_digit())
    {
        return true;
    }
    if term.len() >= 20
        && alphanumeric == term.len()
        && term.chars().any(|ch| ch.is_ascii_alphabetic())
        && term.chars().any(|ch| ch.is_ascii_digit())
    {
        return true;
    }
    term.len() >= 24
        && alphanumeric == term.len()
        && term.chars().any(|ch| ch.is_ascii_lowercase())
        && term.chars().any(|ch| ch.is_ascii_uppercase())
        && term.chars().any(|ch| ch.is_ascii_digit())
}
