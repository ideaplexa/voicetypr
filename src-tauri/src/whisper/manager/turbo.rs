//! Large v3 Turbo is one catalog model that either of two files can serve: the
//! 8-bit file every new install downloads, or the f16 file installed before it.
//! The model ID stays `large-v3-turbo`, so settings never change, and an
//! installed f16 file keeps working without a new download.

use std::path::Path;

use super::ModelInfo;

pub(super) const TURBO: &str = "large-v3-turbo";

struct TurboFile {
    /// Name in the models folder. The two differ so a loaded copy of one is
    /// never mistaken for the other after a delete and a new download.
    file_name: &'static str,
    size: u64,
    url: &'static str,
    sha256: &'static str,
}

const Q8: TurboFile = TurboFile {
    file_name: "large-v3-turbo-q8_0.bin",
    size: 874_188_075,
    url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-large-v3-turbo-q8_0.bin",
    sha256: "317eb69c11673c9de1e1f0d459b253999804ec71ac4c23c17ecf5fbe24e259a1",
};

const F16: TurboFile = TurboFile {
    file_name: "large-v3-turbo.bin",
    size: 1_624_555_275,
    url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-large-v3-turbo.bin",
    sha256: "1fc70f774d38eb169993ac391eea357ef47c88757ef72ee5943879b7e8e2bc69",
};

impl TurboFile {
    fn is_installed(&self, models_dir: &Path) -> bool {
        std::fs::metadata(models_dir.join(self.file_name)).is_ok_and(|m| m.len() == self.size)
    }

    fn describe(&self, info: &mut ModelInfo) {
        info.size = self.size;
        info.url = self.url.to_string();
        info.sha256 = self.sha256.to_string();
    }
}

pub(super) fn catalog_entry() -> ModelInfo {
    ModelInfo {
        name: TURBO.to_string(),
        display_name: "Large v3 Turbo".to_string(),
        size: Q8.size,
        url: Q8.url.to_string(),
        sha256: Q8.sha256.to_string(),
        downloaded: false,
        speed_score: 7,    // 6x faster than large-v3
        accuracy_score: 9, // Comparable to large-v2
        recommended: true, // Recommended model
    }
}

/// Points Turbo's entry at the file that serves it: a complete f16 file when one
/// is installed, otherwise the 8-bit file. Other models are left alone.
pub(super) fn resolve(info: &mut ModelInfo, models_dir: &Path) {
    if info.name == TURBO {
        let file = if F16.is_installed(models_dir) {
            &F16
        } else {
            &Q8
        };
        file.describe(info);
    }
}

/// The file Turbo's entry points at; `None` for every other model.
pub(super) fn file_name(info: &ModelInfo) -> Option<&'static str> {
    (info.name == TURBO).then_some(if info.size == F16.size {
        F16.file_name
    } else {
        Q8.file_name
    })
}

/// Bytes of the 8-bit file offered over an installed legacy f16 file. `None`
/// unless the complete f16 file is the one serving Turbo, so a fresh install
/// or an already-swapped install is not offered an update.
pub(super) fn update_size(info: &ModelInfo, models_dir: &Path) -> Option<u64> {
    // `resolve` prefers a complete f16 file, so it is the active file whenever
    // present; the 8-bit file is the offer that replaces it.
    (info.name == TURBO && F16.is_installed(models_dir)).then_some(Q8.size)
}

/// The 8-bit file name, so a download can target it explicitly when swapping.
pub(super) fn q8_file_name() -> &'static str {
    Q8.file_name
}

pub(super) fn removable_file_names() -> [&'static str; 4] {
    [
        Q8.file_name,
        F16.file_name,
        "large-v3-turbo-q8_0.bin.partial",
        "large-v3-turbo.bin.partial",
    ]
}

/// After the 8-bit file is installed, frees what an interrupted f16 download
/// left behind: nothing else would ever reuse or remove it. A complete f16 file
/// (or one whose metadata could not be inspected) always stays.
pub(super) fn remove_unusable_legacy(info: &ModelInfo, models_dir: &Path) {
    if file_name(info) != Some(Q8.file_name) {
        return;
    }
    let legacy = models_dir.join(F16.file_name);
    let mut leftovers = vec![legacy.with_extension("bin.partial")];
    if std::fs::metadata(&legacy).is_ok_and(|m| m.len() != F16.size) {
        leftovers.push(legacy);
    }
    for leftover in leftovers {
        match std::fs::remove_file(leftover) {
            Ok(()) => log::info!("Removed an incomplete Large v3 Turbo download"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => log::warn!(
                "Cannot remove an incomplete Large v3 Turbo download: {:?}",
                e.kind()
            ),
        }
    }
}

/// After the 8-bit file is verified and in place, frees the legacy f16 file it
/// replaces (and any interrupted f16 download) so `resolve` picks the 8-bit
/// file. Only runs when `info` is the 8-bit file itself.
pub(super) fn retire_legacy_after_swap(info: &ModelInfo, models_dir: &Path) {
    if file_name(info) != Some(Q8.file_name) {
        return;
    }
    for name in [F16.file_name, "large-v3-turbo.bin.partial"] {
        match std::fs::remove_file(models_dir.join(name)) {
            Ok(()) => log::info!("Removed the legacy Large v3 Turbo file after the 8-bit swap"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => log::warn!(
                "Cannot remove the legacy Large v3 Turbo file: {:?}",
                e.kind()
            ),
        }
    }
}
