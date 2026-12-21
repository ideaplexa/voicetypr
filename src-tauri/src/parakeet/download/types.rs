use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) const MARKER: &str = ".verified-revision";
pub(crate) const STALL: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug)]
pub struct ModelFile {
    pub name: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub struct Manifest<'a> {
    /// The model id, which is also its folder under the models root.
    pub model: &'a str,
    /// The model family as user-facing errors name it, such as "Parakeet".
    pub label: &'a str,
    pub revision: &'a str,
    pub files: &'a [ModelFile],
}

/// Where a set of files is published: `{host}/{repository}/resolve/{revision}/{file}`.
#[derive(Clone, Copy, Debug)]
pub struct Published {
    pub host: &'static str,
    pub repository: &'static str,
    pub revision: &'static str,
}

impl Published {
    pub(crate) fn page_url(&self) -> String {
        format!("{}/{}", self.host, self.repository)
    }

    pub(crate) fn file_url(&self, name: &str) -> String {
        format!(
            "{}/{}/resolve/{}/{name}",
            self.host, self.repository, self.revision
        )
    }
}

pub fn total_size(files: &[ModelFile]) -> u64 {
    files.iter().map(|file| file.size).sum()
}

pub fn model_directory(root: &Path, model: &str) -> PathBuf {
    root.join(model)
}

pub fn is_downloaded(directory: &Path, revision: &str, files: &[ModelFile]) -> bool {
    if !directory.is_dir()
        || std::fs::read_to_string(directory.join(MARKER))
            .ok()
            .as_deref()
            != Some(revision)
    {
        return false;
    }
    files.iter().all(|file| {
        directory
            .join(file.name)
            .metadata()
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() == file.size)
    })
}
