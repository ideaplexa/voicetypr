//! Golden and recorded-response JSONL: loading, validation, provider/model
//! grouping and the production output guard. Errors never echo file contents.
use super::EvalResult;
use crate::ai::{
    fallback_reason::FallbackReason,
    output_guard::{self, Author},
    polish::{PolishOutcome, PolishTimings},
    polish_score::GoldenCase,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader},
    path::Path,
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Response {
    pub(super) id: String,
    pub(super) output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) outcome: Option<PolishOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) fallback_reason: Option<FallbackReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) timings_ms: Option<PolishTimings>,
}

/// Guarded responses with their golden case, keyed by `(provider, model)`.
pub(super) type Groups<'a> = BTreeMap<(String, String), Vec<(&'a GoldenCase, Response)>>;

pub(super) fn read_jsonl<T: serde::de::DeserializeOwned>(path: &Path) -> EvalResult<Vec<T>> {
    let file = fs::File::open(path).map_err(|_| "Cannot open evaluation data")?;
    BufReader::new(file)
        .lines()
        .enumerate()
        .map(|(index, line)| {
            let line = line.map_err(|_| "Cannot read evaluation data")?;
            serde_json::from_str(&line)
                .map_err(|_| format!("Invalid evaluation JSON at line {}", index + 1).into())
        })
        .collect()
}

pub(super) fn safe_label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 150
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.:/".contains(&b))
}

pub(super) fn load_golden(path: &Path) -> EvalResult<Vec<GoldenCase>> {
    let cases: Vec<GoldenCase> = read_jsonl(path)?;
    if cases.is_empty() {
        return Err("Golden set is empty".into());
    }
    check_golden(&cases)?;
    Ok(cases)
}

pub(super) fn check_golden(cases: &[GoldenCase]) -> EvalResult<()> {
    let mut ids = BTreeSet::new();
    for c in cases {
        if !safe_label(&c.id)
            || c.tags.iter().any(|t| !safe_label(t))
            || !ids.insert(&c.id)
            || c.input.is_empty()
            || c.expect
                .max_len_ratio
                .is_some_and(|r| !r.is_finite() || r <= 0.0)
        {
            return Err("Invalid or duplicate golden case metadata".into());
        }
    }
    Ok(())
}

pub(super) fn load_groups<'a>(path: &Path, golden: &'a [GoldenCase]) -> EvalResult<Groups<'a>> {
    let responses: Vec<Response> = read_jsonl(path)?;
    let mut groups = Groups::new();
    let mut seen = BTreeSet::new();
    for mut response in responses {
        let provider = response.provider.take().unwrap_or_else(|| "fixture".into());
        let model = response.model.take().unwrap_or_else(|| "recorded".into());
        if !safe_label(&provider)
            || (!model.is_empty() && !safe_label(&model))
            || !seen.insert((provider.clone(), model.clone(), response.id.clone()))
        {
            return Err("Invalid or duplicate fixture metadata".into());
        }
        let case = golden
            .iter()
            .find(|c| c.id == response.id)
            .ok_or("Fixture contains an unknown case id")?;
        let timing = response.timings_ms.as_ref().map(|t| t.total);
        if timing.is_some_and(|t| !t.is_finite() || t < 0.0) {
            return Err("Invalid fixture timing".into());
        }
        apply_fixture_guard(case, &mut response, fixture_author(&provider));
        groups
            .entry((provider, model))
            .or_default()
            .push((case, response));
    }
    if groups.is_empty() {
        return Err("Fixture is empty".into());
    }
    Ok(groups)
}

/// Who wrote a stored output, from its provider label: an unlabelled or
/// local recording is the built-in model's, and gets its stricter guard.
pub(super) fn fixture_author(provider: &str) -> Author {
    if provider == "fixture" || provider.starts_with("local") {
        Author::BuiltIn
    } else {
        Author::Hosted
    }
}

pub(super) fn apply_fixture_guard(case: &GoldenCase, response: &mut Response, author: Author) {
    if let Err(reason) = output_guard::check(&case.input, &response.output, author) {
        response.output = case.input.clone();
        response.outcome = Some(PolishOutcome::FallbackRaw);
        response.fallback_reason =
            Some(FallbackReason::from_code(reason.code()).expect("guard code"));
    }
}

pub(super) fn recording_file(path: &Path) -> EvalResult<fs::File> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|_| "Cannot create recording directory")?;
    let parent = fs::canonicalize(parent).map_err(|_| "Cannot resolve recording directory")?;
    // Discover the repository containing the destination at runtime, including
    // worktrees (.git files). A build-time checkout path is not a privacy boundary.
    if let Some(repo) = parent.ancestors().find(|p| p.join(".git").exists()) {
        let local = repo.join("perf-corpus/polish/local");
        if !parent.starts_with(local) && !parent.starts_with(repo.join(".tmp")) {
            return Err(
                "In-repo recordings must be under perf-corpus/polish/local or .tmp (gitignored)"
                    .into(),
            );
        }
        let destination = parent.join(path.file_name().ok_or("Recording must name a file")?);
        // Do not assume another checkout has our ignore rules, or allow a
        // deleted tracked file to be recreated with raw content. Capture output
        // so git cannot print a private destination path to stderr.
        let ignored = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["check-ignore", "--quiet", "--"])
            .arg(&destination)
            .output()
            .map_err(|_| "Cannot verify recording privacy with git")?;
        if !ignored.status.success() {
            return Err("Recording destination must be gitignored and untracked".into());
        }
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|_| "Recording file must be new and writable".into())
}
