//! The embedded Local Light release manifest. It is the one source of truth
//! for the files the engine reads and the files delivery downloads: pinned
//! sizes and SHA-256 digests, per-platform weight layouts, and the optional
//! Hugging Face publication.
use crate::parakeet::download::ModelFile;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::{Component, Path};
use std::sync::LazyLock;

pub(crate) const DIRECTORY: &str = "local-light";
pub(crate) const TOKENIZER: &str = "tokenizer.json";
pub(crate) const RELEASE: &str = include_str!("../../../models/local-light/artifact.json");
pub(crate) const THRESHOLDS: &str = include_str!("../../../models/local-light/thresholds.json");
pub(crate) const THRESHOLDS_SHA256: &str =
    "d3465b0f8661377f3a6eb376fac6fd9e43dc93212ba1fd157f8acef9653ede78";

#[cfg(target_os = "macos")]
pub(crate) const WEIGHTS: &str = "tagger.mlmodelc";
#[cfg(not(target_os = "macos"))]
pub(crate) const WEIGHTS: &str = "tagger.onnx";

const SHARED_NAMES: [&str; 5] = [
    TOKENIZER,
    "LICENSE",
    "MODIFIED-WEIGHTS.txt",
    "NOTICE",
    "GEMMA-TERMS-OF-USE.txt",
];
const MACOS_NAMES: [&str; 5] = [
    "tagger.mlmodelc/weights/weight.bin",
    "tagger.mlmodelc/model.mil",
    "tagger.mlmodelc/coremldata.bin",
    "tagger.mlmodelc/metadata.json",
    "tagger.mlmodelc/analytics/coremldata.bin",
];
const WINDOWS_NAMES: [&str; 1] = ["tagger.onnx"];

#[derive(Clone, Copy, Debug)]
pub(crate) struct Source<'a> {
    pub host: &'a str,
    pub repository: &'a str,
    pub revision: &'a str,
}

impl<'a> Source<'a> {
    fn file_url(&self, name: &str) -> String {
        format!(
            "{}/{}/resolve/{}/{name}",
            self.host, self.repository, self.revision
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PlatformArtifact {
    pub revision: &'static str,
    pub files: &'static [ModelFile],
}

/// An owned copy of one platform's file pins for an async download operation.
#[derive(Clone, Debug)]
pub(crate) struct DeliveryArtifact {
    pub revision: &'static str,
    pub files: Vec<ModelFile>,
    pub download_size: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseManifest<'a> {
    #[serde(borrow)]
    source: Option<ManifestSource<'a>>,
    #[serde(borrow)]
    shared_files: Vec<ManifestFile<'a>>,
    #[serde(borrow)]
    platforms: Platforms<'a>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestSource<'a> {
    host: &'a str,
    repository: &'a str,
    revision: &'a str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Platforms<'a> {
    #[serde(borrow)]
    macos: PlatformFiles<'a>,
    #[serde(borrow)]
    windows_x64: PlatformFiles<'a>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlatformFiles<'a> {
    artifact_revision: &'a str,
    #[serde(borrow)]
    files: Vec<ManifestFile<'a>>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestFile<'a> {
    name: &'a str,
    size: u64,
    sha256: &'a str,
}

struct OwnedPlatform {
    revision: &'static str,
    files: Vec<ModelFile>,
    download_size: u64,
}

pub(crate) struct ParsedRelease {
    source: Option<Source<'static>>,
    macos: OwnedPlatform,
    windows_x64: OwnedPlatform,
}

fn hex_id(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 96
        && slug
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn allowed_host(host: &str) -> bool {
    host == "https://huggingface.co"
        || cfg!(test)
            && reqwest::Url::parse(host).is_ok_and(|url| {
                url.scheme() == "http"
                    && url.host_str() == Some("127.0.0.1")
                    && url.port().is_some()
                    && url.path() == "/"
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none()
            })
}

fn valid_path(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 160
        && !name.starts_with('.')
        && Path::new(name)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn convert_files(files: &[ManifestFile<'static>], expected: &[&str]) -> Result<Vec<ModelFile>, ()> {
    if files.len() != expected.len()
        || files
            .iter()
            .zip(expected)
            .any(|(file, expected)| file.name != *expected)
    {
        return Err(());
    }
    let mut total = 0u64;
    let mut converted = Vec::with_capacity(files.len());
    for file in files {
        if file.size == 0 || !hex_id(file.sha256, 64) || !valid_path(file.name) {
            return Err(());
        }
        total = total.checked_add(file.size).ok_or(())?;
        converted.push(ModelFile {
            name: file.name,
            size: file.size,
            sha256: file.sha256,
        });
    }
    Ok(converted)
}

fn convert_platform(
    platform: &PlatformFiles<'static>,
    expected: &[&str],
    shared: &[ModelFile],
) -> Result<OwnedPlatform, ()> {
    if !hex_id(platform.artifact_revision, 40) {
        return Err(());
    }
    let model_files = convert_files(&platform.files, expected)?;
    let files = [&model_files[..], shared].concat();
    let download_size = files
        .iter()
        .try_fold(0u64, |total, file| total.checked_add(file.size))
        .ok_or(())?;
    Ok(OwnedPlatform {
        revision: platform.artifact_revision,
        files,
        download_size,
    })
}

pub(crate) fn parse_release(text: &'static str) -> Result<ParsedRelease, ()> {
    let manifest: ReleaseManifest<'static> = serde_json::from_str(text).map_err(|_| ())?;
    if let Some(source) = &manifest.source {
        if !allowed_host(source.host)
            || !hex_id(source.revision, 40)
            || !source
                .repository
                .split_once('/')
                .is_some_and(|(owner, name)| {
                    owner.eq_ignore_ascii_case("IdeaPlexa") && valid_slug(name)
                })
        {
            return Err(());
        }
    }
    let shared_files = convert_files(&manifest.shared_files, &SHARED_NAMES)?;
    let macos = convert_platform(&manifest.platforms.macos, &MACOS_NAMES, &shared_files)?;
    let windows_x64 = convert_platform(
        &manifest.platforms.windows_x64,
        &WINDOWS_NAMES,
        &shared_files,
    )?;
    Ok(ParsedRelease {
        source: manifest.source.as_ref().map(|source| Source {
            host: source.host,
            repository: source.repository,
            revision: source.revision,
        }),
        macos,
        windows_x64,
    })
}

impl ParsedRelease {
    pub(crate) fn source(&self) -> Option<Source<'static>> {
        self.source
    }

    pub(crate) fn delivery_artifact(&self, key: &str) -> Option<DeliveryArtifact> {
        let platform = match key {
            "macos" => &self.macos,
            "windows_x64" => &self.windows_x64,
            _ => return None,
        };
        Some(DeliveryArtifact {
            revision: platform.revision,
            files: platform.files.clone(),
            download_size: platform.download_size,
        })
    }
}

static PARSED: LazyLock<Result<ParsedRelease, ()>> = LazyLock::new(|| parse_release(RELEASE));

fn platform<'a>(parsed: &'a ParsedRelease, key: &str) -> Option<&'a OwnedPlatform> {
    match key {
        "macos" => Some(&parsed.macos),
        "windows_x64" => Some(&parsed.windows_x64),
        _ => None,
    }
}

fn artifact_for(parsed: &'static ParsedRelease, key: &str) -> Option<PlatformArtifact> {
    let platform = platform(parsed, key)?;
    Some(PlatformArtifact {
        revision: platform.revision,
        files: &platform.files,
    })
}

pub(crate) fn artifact(key: &str) -> Option<PlatformArtifact> {
    PARSED
        .as_ref()
        .ok()
        .and_then(|parsed| artifact_for(parsed, key))
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const PLATFORM_KEY: Option<&'static str> = Some("macos");
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
const PLATFORM_KEY: Option<&'static str> = Some("windows_x64");
#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "windows", target_arch = "x86_64")
)))]
const PLATFORM_KEY: Option<&'static str> = None;

pub(crate) fn platform_key() -> Option<&'static str> {
    PLATFORM_KEY
}

pub(crate) fn platform_supported() -> bool {
    platform_key().is_some()
}

pub(crate) fn current() -> Option<PlatformArtifact> {
    artifact(platform_key()?)
}

pub(crate) fn file_url(source: &Source<'_>, name: &str) -> String {
    source.file_url(name)
}

/// Installed as pinned: the marker names this revision and every file has
/// its pinned size. The full hash ran when the marker was written or when
/// delivery last verified the install.
pub(crate) fn installed(directory: &std::path::Path) -> bool {
    current().is_some_and(|artifact| {
        crate::parakeet::download::is_downloaded(directory, artifact.revision, artifact.files)
    })
}

static PARSED_THRESHOLDS: LazyLock<Option<super::text::Thresholds>> = LazyLock::new(|| {
    (format!("{:x}", Sha256::digest(THRESHOLDS)) == THRESHOLDS_SHA256)
        .then(|| super::text::Thresholds::parse(THRESHOLDS))
        .flatten()
});

pub(crate) fn thresholds() -> Option<&'static super::text::Thresholds> {
    PARSED_THRESHOLDS.as_ref()
}
