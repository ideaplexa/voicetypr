//! Windows ONNX Parakeet models: the files each one downloads, where they are
//! published, and the update from an earlier export. The transaction itself
//! lives in `parakeet::download`.
#![cfg_attr(
    not(all(target_os = "windows", target_arch = "x86_64")),
    allow(dead_code)
)]

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use reqwest::Client;
use tokio::fs;

use crate::parakeet::download::{
    self as transaction, download, is_downloaded, model_directory, reclaim_transactions,
    total_size, DownloadRequest, Manifest, ModelFile, Published, STALL,
};

/// How download errors name these models.
const LABEL: &str = "Parakeet";

pub const MODEL_ID: &str = "parakeet-tdt-0.6b-v3";
pub const ULTRA_ID: &str = "parakeet-ultra";

// MOI-1455: where Voicetypr's own Windows exports are published. The earlier
// istupakov V3 export stays accepted, with IdeaPlexa's build offered as the update.
const V3_PUBLISHED: Option<Published> = Some(Published {
    host: "https://huggingface.co",
    repository: "ideaplexa/parakeet-tdt-0.6b-v3-onnx-u8-voicetypr",
    revision: "59e1015a7a6154bbde56f6cc132423634b4911cb",
});
const ULTRA_PUBLISHED: Option<Published> = Some(Published {
    host: "https://huggingface.co",
    repository: "ideaplexa/parakeet-ultra-onnx-u8-voicetypr",
    revision: "c4ceb4a24d2658cf9f83b1582509dcebdc110495",
});

/// NVIDIA Parakeet TDT V3, exported to ONNX and quantized by Voicetypr (MOI-1438).
const V3_FILES: [ModelFile; 3] = [
    ModelFile {
        name: "encoder-model.int8.onnx",
        size: 894_357_607,
        sha256: "0874bc2b15de1b2211c73778b3529d53cf7ee9d2fbde7679951857a64eae59c8",
    },
    ModelFile {
        name: "decoder_joint-model.int8.onnx",
        size: 53_648_619,
        sha256: "4b26676750d249071b24824d81744439e157a1771509d281403a4598db12be8d",
    },
    VOCAB,
];

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub(super) fn own_u8_v3_manifest() -> Manifest<'static> {
    Manifest {
        model: "parakeet-v3-ort-local",
        label: LABEL,
        revision: "own-u8-v3-v1",
        files: &V3_FILES,
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub(super) fn published_own_u8_v3_manifest() -> Option<Manifest<'static>> {
    V3_PUBLISHED.map(|source| Manifest {
        model: MODEL_ID,
        revision: source.revision,
        ..own_u8_v3_manifest()
    })
}

/// Parakeet Ultra by Moondream, converted and quantized the same way.
const ULTRA_FILES: [ModelFile; 3] = [
    ModelFile {
        name: "encoder-model.int8.onnx",
        size: 894_357_844,
        sha256: "99b3a2b1616e33638c2c42e80f4af14dad4d92e2966869d5d24012d928dacc1b",
    },
    ModelFile {
        name: "decoder_joint-model.int8.onnx",
        size: 53_648_622,
        sha256: "7115c12838436296aefc3f2126b4ba1f54f55a8fcf13c9f0637103a60455141c",
    },
    VOCAB,
];

const VOCAB: ModelFile = ModelFile {
    name: "vocab.txt",
    size: 93_939,
    sha256: "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
};

/// A set of files and where they are published.
#[derive(Clone, Copy, Debug)]
pub struct Release {
    pub published: Published,
    pub files: &'static [ModelFile],
}

/// The V3 export earlier versions downloaded.
const ISTUPAKOV_V3: Release = Release {
    published: Published {
        host: "https://huggingface.co",
        repository: "istupakov/parakeet-tdt-0.6b-v3-onnx",
        revision: "8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce",
    },
    files: &[
        ModelFile {
            name: "encoder-model.int8.onnx",
            size: 652_183_999,
            sha256: "6139d2fa7e1b086097b277c7149725edbab89cc7c7ae64b23c741be4055aff09",
        },
        ModelFile {
            name: "decoder_joint-model.int8.onnx",
            size: 18_202_004,
            sha256: "eea7483ee3d1a30375daedc8ed83e3960c91b098812127a0d99d1c8977667a70",
        },
        VOCAB,
    ],
};

/// One Windows ONNX model: Voicetypr's own export, and the export earlier
/// versions downloaded. The earlier one stays the download until ours is
/// published; after that a folder verified at it keeps working, with ours
/// offered as an update.
pub struct OnnxModel {
    pub id: &'static str,
    ours: Option<Published>,
    files: &'static [ModelFile],
    earlier: Option<Release>,
}

pub static V3: OnnxModel = OnnxModel {
    id: MODEL_ID,
    ours: V3_PUBLISHED,
    files: &V3_FILES,
    earlier: Some(ISTUPAKOV_V3),
};

pub static ULTRA: OnnxModel = OnnxModel {
    id: ULTRA_ID,
    ours: ULTRA_PUBLISHED,
    files: &ULTRA_FILES,
    earlier: None,
};

pub static MODELS: [&OnnxModel; 2] = [&V3, &ULTRA];

pub fn model(id: &str) -> Option<&'static OnnxModel> {
    MODELS.iter().copied().find(|model| model.id == id)
}

/// What is in a model's folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Installed {
    /// Verified at the revision a download installs now.
    Current,
    /// Verified at the earlier export: usable, with ours offered as an update.
    Earlier,
    Missing,
}

impl OnnxModel {
    /// What a download installs now, if anything can be downloaded.
    pub fn current(&self) -> Option<Release> {
        self.ours
            .map(|published| Release {
                published,
                files: self.files,
            })
            .or(self.earlier)
    }

    /// Whether the model is offered at all.
    pub fn is_available(&self) -> bool {
        self.current().is_some()
    }

    pub fn manifest(&self) -> Option<Manifest<'static>> {
        self.current().map(|release| Manifest {
            model: self.id,
            label: LABEL,
            revision: release.published.revision,
            files: release.files,
        })
    }

    pub fn page_url(&self) -> Option<String> {
        self.current().map(|release| release.published.page_url())
    }

    /// The download size of what a download installs now.
    pub fn size(&self) -> u64 {
        total_size(self.current().map_or(self.files, |release| release.files))
    }

    pub fn directory(&self, root: &Path) -> PathBuf {
        model_directory(root, self.id)
    }

    pub fn installed(&self, root: &Path) -> Installed {
        let directory = self.directory(root);
        if self
            .manifest()
            .is_some_and(|manifest| is_downloaded(&directory, manifest.revision, manifest.files))
        {
            return Installed::Current;
        }
        match (self.ours, self.earlier) {
            (Some(_), Some(earlier))
                if is_downloaded(&directory, earlier.published.revision, earlier.files) =>
            {
                Installed::Earlier
            }
            _ => Installed::Missing,
        }
    }

    /// The size of the update offered over an earlier verified folder, if any.
    #[cfg(test)]
    pub fn update_size(&self, root: &Path) -> Option<u64> {
        (self.installed(root) == Installed::Earlier).then(|| self.size())
    }

    /// Bytes the verified install takes on disk: the earlier export's files
    /// when that is what is installed, otherwise the current download size.
    pub fn size_for_install(&self, installed: Installed) -> u64 {
        match installed {
            Installed::Earlier => self
                .earlier
                .map_or_else(|| self.size(), |earlier| total_size(earlier.files)),
            Installed::Current | Installed::Missing => self.size(),
        }
    }

    // Recovery compares a backup with the current pin when there is one; an
    // earlier revision is accepted by its marker and non-empty files.
    fn recovery_manifest(&self) -> Manifest<'static> {
        self.manifest().unwrap_or(Manifest {
            model: self.id,
            label: LABEL,
            revision: "",
            files: self.files,
        })
    }
}

pub async fn recover_on_startup(
    root: &Path,
    operation_lock: &tokio::sync::Mutex<()>,
) -> Result<bool, String> {
    let _guard = operation_lock.lock().await;
    fs::create_dir_all(root)
        .await
        .map_err(|_| "Cannot inspect the Parakeet model directory".to_string())?;
    let mut changed = false;
    for model in MODELS {
        changed |= reclaim_transactions(root, &model.recovery_manifest()).await?;
    }
    Ok(changed)
}

/// Installs the model's current files. Over an earlier verified folder this is
/// the update: the old files keep working until the new set is verified and
/// published, and a failed or cancelled update leaves them in place.
#[allow(clippy::too_many_arguments)]
pub async fn download_published(
    model: &OnnxModel,
    client: &Client,
    root: &Path,
    operation_lock: &tokio::sync::Mutex<()>,
    gate: &tokio::sync::Mutex<()>,
    unload: impl std::future::Future<Output = ()>,
    cancel: Arc<AtomicBool>,
    progress: impl FnMut(u64, u64),
) -> Result<(), String> {
    let Some(release) = model.current() else {
        return Err("This Parakeet model can't be downloaded yet.".into());
    };
    let manifest = Manifest {
        model: model.id,
        label: LABEL,
        revision: release.published.revision,
        files: release.files,
    };
    download(
        DownloadRequest {
            client,
            root,
            manifest: &manifest,
            operation_lock,
            gate,
            cancel,
            stall: STALL,
        },
        |name| release.published.file_url(name),
        unload,
        progress,
    )
    .await
}

/// Serialize against download, then hold the shared model gate only while
/// unloading and removing the active model.
pub async fn delete(
    operation_lock: &tokio::sync::Mutex<()>,
    gate: &tokio::sync::Mutex<()>,
    root: &Path,
    model: &OnnxModel,
    unload: impl std::future::Future<Output = ()>,
) -> Result<(), String> {
    transaction::delete(
        operation_lock,
        gate,
        root,
        &model.recovery_manifest(),
        unload,
    )
    .await
}

#[cfg(test)]
#[path = "download_tests.rs"]
mod tests;
