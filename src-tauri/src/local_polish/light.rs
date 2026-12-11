//! Local Light, the local Polish line behind the Labs flag: format.rs removals,
//! then the frozen punctuation-and-case tagger (checkpoint f21df249, thresholds
//! d3465b0f). Only punctuation and letter case may change; on a word mismatch
//! or any failure the take keeps format.rs's text.
use super::labs::{Reason, BUDGET};
use crate::ai::output_guard::OutputGuardReason;
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "macos")]
mod coreml;
#[cfg(target_os = "macos")]
use coreml as engine;
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod model;
#[cfg(test)]
mod tests;
pub(crate) mod text;
#[cfg(any(
    target_os = "macos",
    all(target_os = "windows", target_arch = "x86_64")
))]
mod tokens;

pub(crate) const MODEL: &str = "mmbert-small-tagger-f21df249";

#[cfg_attr(
    not(any(
        target_os = "macos",
        all(target_os = "windows", target_arch = "x86_64")
    )),
    allow(dead_code)
)]
mod artifact {
    use crate::parakeet::download::{Manifest, ModelFile};
    use sha2::{Digest, Sha256};
    use std::sync::LazyLock;

    pub(super) const DIRECTORY: &str = "local-light";
    pub(super) const TOKENIZER: &str = "tokenizer.json";

    /// The ONNX export: int8 token embedding, fp16 other weights.
    #[cfg(not(target_os = "macos"))]
    pub(super) const WEIGHTS: &str = "tagger.onnx";
    #[cfg(not(target_os = "macos"))]
    pub(super) const REVISION: &str = "206432a29f8d5d806e3bf8d59a9249632adb3ef4";
    #[cfg(not(target_os = "macos"))]
    pub(super) const MODEL_FILES: [ModelFile; 1] = [ModelFile {
        name: WEIGHTS,
        size: 184_283_780,
        sha256: "206432a29f8d5d806e3bf8d59a9249632adb3ef4f90e0df7ad1ce142c5d8e17e",
    }];

    /// The compiled Core ML model the sidecar loads: an ML Program, fp32
    /// weights and compute, compiled by coremlcompiler so users never compile.
    #[cfg(target_os = "macos")]
    pub(super) const WEIGHTS: &str = "tagger.mlmodelc";
    #[cfg(target_os = "macos")]
    pub(super) const REVISION: &str = "38fcffc804d09a7d59837ee5f448800a921e8c90";
    #[cfg(target_os = "macos")]
    pub(super) const MODEL_FILES: [ModelFile; 5] = [
        ModelFile {
            name: "tagger.mlmodelc/weights/weight.bin",
            size: 562_016_192,
            sha256: "38fcffc804d09a7d59837ee5f448800a921e8c9078172429ebde54c0ed0a0812",
        },
        ModelFile {
            name: "tagger.mlmodelc/model.mil",
            size: 355_574,
            sha256: "6a87fd4038623d4d4241a1ee5e0a2a13324cfa00783055a46f3251ee15f74855",
        },
        ModelFile {
            name: "tagger.mlmodelc/coremldata.bin",
            size: 467,
            sha256: "6651550aac8401aafe731e31474361c11994ab5943bc25cc9a073334ba00fb1a",
        },
        ModelFile {
            name: "tagger.mlmodelc/metadata.json",
            size: 2_619,
            sha256: "0629ae81db187087d4bd5d483127b98988cd1eb5b055a525a5dcdcd9f83aa1bd",
        },
        ModelFile {
            name: "tagger.mlmodelc/analytics/coremldata.bin",
            size: 243,
            sha256: "8b4507a14e43499a6de31dd0e3e6f29aa1e0ee02792a2cc664f400c338d1cde8",
        },
    ];

    /// Travel with every platform's weights; all but the tokenizer are in
    /// models/local-light.
    pub(super) const SHARED_FILES: [ModelFile; 5] = [
        ModelFile {
            name: TOKENIZER,
            size: 17_525_329,
            sha256: "197d4cc5406ee12cc50c8b5511f2393cc32d9db321545979ce041c1199178356",
        },
        ModelFile {
            name: "LICENSE",
            size: 1_065,
            sha256: "6ece9b1d32c0963e36ac7ce8615285d3130f8ace2e596d4ee6fa3e74257103a6",
        },
        ModelFile {
            name: "MODIFIED-WEIGHTS.txt",
            size: 1_400,
            sha256: "29c404f7e4f0393753858e6226bb38e6be8d78177774099088bdb4d97beed405",
        },
        ModelFile {
            name: "NOTICE",
            size: 96,
            sha256: "32ac2e21bc397cf44a98d569dde8229f436f6789ffe91135c0fb8ff664eb0534",
        },
        ModelFile {
            name: "GEMMA-TERMS-OF-USE.txt",
            size: 10_461,
            sha256: "6107e406c32fc6d16c15ec8c443d26b11e7b24b0c4c217be2463ef5b5f10d140",
        },
    ];

    static FILES: LazyLock<Vec<ModelFile>> =
        LazyLock::new(|| [&MODEL_FILES[..], &SHARED_FILES[..]].concat());
    pub(super) const THRESHOLDS: &str = include_str!("../../models/local-light/thresholds.json");
    pub(super) const THRESHOLDS_SHA256: &str =
        "d3465b0f8661377f3a6eb376fac6fd9e43dc93212ba1fd157f8acef9653ede78";

    pub(super) fn manifest() -> Manifest<'static> {
        Manifest {
            model: super::MODEL,
            label: "Local Light",
            revision: REVISION,
            files: &FILES,
        }
    }

    static PARSED: LazyLock<Option<super::text::Thresholds>> = LazyLock::new(|| {
        (format!("{:x}", Sha256::digest(THRESHOLDS)) == THRESHOLDS_SHA256)
            .then(|| super::text::Thresholds::parse(THRESHOLDS))
            .flatten()
    });

    pub(super) fn thresholds() -> Option<&'static super::text::Thresholds> {
        PARSED.as_ref()
    }
}

/// Keeps `tagged` only when its words, in order and on the same lines, are
/// format.rs's words.
pub(crate) fn accept(formatted: &str, tagged: String) -> Result<String, Reason> {
    if text::same_words(formatted, &tagged) {
        Ok(tagged)
    } else {
        Err(Reason::Guard(OutputGuardReason::ChangedContent))
    }
}

pub(crate) struct Light {
    directory: PathBuf,
    engine: engine::Engine,
}

impl Light {
    /// The app's Light; on macOS it reaches the tagger through the app's sidecar.
    pub(crate) fn for_app(app_local_data: &Path, app: &tauri::AppHandle) -> Self {
        let light = Self::new(app_local_data);
        #[cfg(target_os = "macos")]
        light.engine.connect(app.clone());
        #[cfg(not(target_os = "macos"))]
        let _ = app;
        light
    }

    pub(crate) fn new(app_local_data: &Path) -> Self {
        Self {
            directory: crate::parakeet::download::model_directory(
                &app_local_data.join(artifact::DIRECTORY),
                MODEL,
            ),
            engine: engine::Engine::new(),
        }
    }

    /// The tagged text, or why the take keeps `formatted`.
    pub(crate) async fn attempt(
        &self,
        formatted: &str,
        language: Option<&str>,
        protected: &[String],
        cancel: &CancellationToken,
    ) -> Result<String, Reason> {
        if cancel.is_cancelled() {
            return Err(Reason::Denied);
        }
        let deadline = tokio::time::Instant::now() + BUDGET;
        let group = text::group(language);
        let tagged = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Reason::Denied),
            result = tokio::time::timeout_at(
                deadline,
                self.engine.tag(&self.directory, formatted, &group, protected),
            ) => result.unwrap_or(Err(Reason::Timeout)),
        }?;
        accept(formatted, tagged)
    }

    /// Exit teardown: no new session loads, and a loaded one is dropped.
    pub(crate) async fn shutdown(&self) {
        self.engine.shutdown().await;
    }
}

#[cfg(not(any(
    target_os = "macos",
    all(target_os = "windows", target_arch = "x86_64")
)))]
mod engine {
    use super::Reason;
    use std::path::Path;

    pub(super) struct Engine;

    impl Engine {
        pub(super) fn new() -> Self {
            Self
        }

        pub(super) async fn tag(
            &self,
            _: &Path,
            _: &str,
            _: &str,
            _: &[String],
        ) -> Result<String, Reason> {
            Err(Reason::Unsupported)
        }

        pub(super) async fn shutdown(&self) {}
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod engine {
    use super::{artifact, model::Tagger, text, Reason};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, OnceLock, TryLockError};
    use std::time::{Duration, Instant};

    const THREADS: usize = 4;
    const SHUTDOWN_WAIT: Duration = Duration::from_secs(2);

    #[derive(Default)]
    struct Shared {
        slot: Mutex<Option<Tagger>>,
        ready: AtomicBool,
        verified: AtomicBool,
        failed: OnceLock<Reason>,
        closed: AtomicBool,
        uses: AtomicU64,
    }

    #[derive(Default)]
    pub(super) struct Engine(Arc<Shared>);

    impl Shared {
        fn claim(&self) -> Option<MutexGuard<'_, Option<Tagger>>> {
            match self.slot.try_lock() {
                Ok(slot) => Some(slot),
                Err(TryLockError::Poisoned(poisoned)) => {
                    self.slot.clear_poison();
                    let mut slot = poisoned.into_inner();
                    *slot = None;
                    self.ready.store(false, Ordering::SeqCst);
                    Some(slot)
                }
                Err(TryLockError::WouldBlock) => None,
            }
        }

        fn unload(&self) -> bool {
            match self.claim() {
                Some(mut slot) => {
                    slot.take();
                    self.ready.store(false, Ordering::SeqCst);
                    true
                }
                None => false,
            }
        }

        fn run(
            &self,
            directory: &Path,
            input: &str,
            group: &str,
            protected: &[String],
        ) -> Result<String, Reason> {
            let thresholds = artifact::thresholds().ok_or(Reason::Corrupt)?;
            let mut slot = self.claim().ok_or(Reason::Busy)?;
            if self.closed.load(Ordering::SeqCst) {
                return Err(Reason::Denied);
            }
            if slot.is_none() {
                let loaded =
                    load(directory).map_err(|reason| *self.failed.get_or_init(|| reason))?;
                *slot = Some(loaded);
                self.ready.store(true, Ordering::SeqCst);
            }
            let tagger = slot.as_mut().ok_or(Reason::Crash)?;
            let words = text::split_words(input);
            let probs = tagger
                .probabilities(input, &words)
                .map_err(|_| Reason::BadReply)?;
            Ok(text::render(
                input, &words, &probs, thresholds, group, protected,
            ))
        }
    }

    fn load(directory: &Path) -> Result<Tagger, Reason> {
        let threads = std::thread::available_parallelism()
            .map_or(1, |count| count.get())
            .clamp(1, THREADS);
        Tagger::load(
            &directory.join(artifact::WEIGHTS),
            &directory.join(artifact::TOKENIZER),
            threads,
        )
        .map_err(|_| Reason::Corrupt)
    }

    impl Engine {
        pub(super) fn new() -> Self {
            Self::default()
        }

        /// Runs detached, so a cold load outlives the take that started it.
        /// The runtime is checked before the model; the files are hashed once
        /// per process; a runtime or load failure stays for the process.
        pub(super) async fn tag(
            &self,
            directory: &Path,
            input: &str,
            group: &str,
            protected: &[String],
        ) -> Result<String, Reason> {
            if self.0.closed.load(Ordering::SeqCst) {
                return Err(Reason::Denied);
            }
            if let Some(reason) = self.0.failed.get() {
                return Err(*reason);
            }
            let shared = self.0.clone();
            let directory = directory.to_owned();
            let input = input.to_owned();
            let group = group.to_owned();
            let protected = protected.to_vec();
            let task = tokio::spawn(async move {
                if !shared.ready.load(Ordering::SeqCst) {
                    let runtime =
                        tokio::task::spawn_blocking(crate::parakeet::onnx::runtime::initialize)
                            .await;
                    if !matches!(runtime, Ok(Ok(()))) {
                        return Err(*shared.failed.get_or_init(|| Reason::Unsupported));
                    }
                    if !tokio::fs::try_exists(&directory).await.unwrap_or(false) {
                        return Err(Reason::Missing);
                    }
                    if !shared.verified.load(Ordering::SeqCst) {
                        let manifest = artifact::manifest();
                        if !crate::parakeet::download::verify_installed(&directory, &manifest, None)
                            .await
                        {
                            return Err(Reason::Corrupt);
                        }
                        shared.verified.store(true, Ordering::SeqCst);
                    }
                }
                let worker = shared.clone();
                let result = tokio::task::spawn_blocking(move || {
                    worker.run(&directory, &input, &group, &protected)
                })
                .await
                .unwrap_or(Err(Reason::Crash));
                expire_when_idle(shared);
                result
            });
            task.await.unwrap_or(Err(Reason::Crash))
        }

        pub(super) async fn shutdown(&self) {
            self.0.closed.store(true, Ordering::SeqCst);
            let shared = self.0.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let until = Instant::now() + SHUTDOWN_WAIT;
                while !shared.unload() && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(10));
                }
            })
            .await;
        }
    }

    fn expire_when_idle(shared: Arc<Shared>) {
        let use_id = shared.uses.fetch_add(1, Ordering::SeqCst) + 1;
        tokio::spawn(async move {
            tokio::time::sleep(super::super::IDLE_TIMEOUT).await;
            if shared.uses.load(Ordering::SeqCst) == use_id {
                let _ = tokio::task::spawn_blocking(move || shared.unload()).await;
            }
        });
    }
}
