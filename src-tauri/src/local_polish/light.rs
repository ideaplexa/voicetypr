//! Local Light, the local Polish line behind the Labs flag: format.rs removals,
//! then the frozen punctuation-and-case tagger (checkpoint f21df249, thresholds
//! d3465b0f). Only punctuation and letter case may change; on a word mismatch
//! or any failure the take keeps format.rs's text.
use super::labs::{Reason, BUDGET};
use crate::ai::output_guard::OutputGuardReason;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::Manager;
use tauri_plugin_store::StoreExt;
use tokio::sync::RwLock;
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

pub(crate) mod artifact;
pub(crate) mod delivery;

/// Whether the user can use Local Light as the standalone Clean Dictation
/// cleanup on this take: explicitly opted in, no ready own provider, Keep my
/// words off, and a marker-committed install on a supported platform. Delivery
/// owns full-hash verification before that marker exists.
pub(crate) fn standalone_ready(app: &tauri::AppHandle, own_provider_ready: bool) -> bool {
    let same_language = app.store("settings").ok().is_some_and(|store| {
        let legacy_translate = store
            .get("translate_to_english")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        let task = crate::commands::settings::normalize_transcription_task(
            store
                .get("transcription_task")
                .and_then(|value| value.as_str().map(str::to_owned))
                .as_deref(),
            legacy_translate,
        );
        crate::commands::settings::normalize_final_text_language(
            store
                .get("final_text_language")
                .and_then(|value| value.as_str().map(str::to_owned))
                .as_deref(),
            &task,
        ) == crate::commands::settings::FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT
    });
    super::labs::flag_on(app)
        && !own_provider_ready
        && !crate::ai::keep_words::read(app)
        && same_language
        && artifact::platform_supported()
        && Light::installed_for_app(app)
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

#[derive(Clone)]
pub(crate) struct Light {
    directory: PathBuf,
    engine: engine::Engine,
    installed: Arc<RwLock<()>>,
}

impl Light {
    #[cfg(test)]
    pub(crate) fn new(app_local_data: &Path) -> Self {
        Self::with_install_lock(app_local_data, Arc::new(RwLock::new(())))
    }

    pub(crate) fn with_install_lock(app_local_data: &Path, installed: Arc<RwLock<()>>) -> Self {
        Self {
            directory: crate::parakeet::download::model_directory(
                &app_local_data.join(artifact::DIRECTORY),
                MODEL,
            ),
            engine: engine::Engine::new(),
            installed,
        }
    }

    pub(crate) fn for_app_with_install_lock(
        app_local_data: &Path,
        app: &tauri::AppHandle,
        installed: Arc<RwLock<()>>,
    ) -> Self {
        let light = Self::with_install_lock(app_local_data, installed);
        #[cfg(target_os = "macos")]
        light.engine.connect(app.clone());
        #[cfg(not(target_os = "macos"))]
        let _ = app;
        light
    }

    pub(crate) fn share_install_lock(&mut self, installed: Arc<RwLock<()>>) {
        self.installed = installed;
    }

    /// Whether the pinned, marker-committed artifact is present for this app.
    /// This is the cheap admission check; delivery's status path performs the
    /// full hash verification before it reports Ready.
    pub(crate) fn installed_in(app_local_data: &Path) -> bool {
        artifact::platform_supported()
            && artifact::installed(&crate::parakeet::download::model_directory(
                &app_local_data.join(artifact::DIRECTORY),
                MODEL,
            ))
    }

    pub(crate) fn installed_for_app(app: &tauri::AppHandle) -> bool {
        app.path()
            .app_local_data_dir()
            .ok()
            .is_some_and(|directory| Self::installed_in(&directory))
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
        let install_lease = self
            .installed
            .clone()
            .try_read_owned()
            .map_err(|_| Reason::Repairing)?;
        let deadline = tokio::time::Instant::now() + BUDGET;
        let group = text::group(language);
        let tagged = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Reason::Denied),
            result = tokio::time::timeout_at(
                deadline,
                self.engine.tag(
                    &self.directory,
                    formatted,
                    &group,
                    protected,
                    install_lease,
                ),
            ) => result.unwrap_or(Err(Reason::Timeout)),
        }?;
        accept(formatted, tagged)
    }

    pub(crate) async fn unload_if_idle(&self) -> bool {
        // A detached load still owns the read lease after a take times out.
        let Ok(_exclusive) = self.installed.try_write() else {
            return false;
        };
        self.engine.unload_if_idle().await
    }

    /// Drop a resident engine session so delivery can replace its files; unlike
    /// shutdown, later takes may load the replacement.
    pub(crate) async fn unload(&self) {
        self.engine.unload().await;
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
    use tokio::sync::OwnedRwLockReadGuard;

    #[derive(Clone)]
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
            _install_lease: OwnedRwLockReadGuard<()>,
        ) -> Result<String, Reason> {
            Err(Reason::Unsupported)
        }

        pub(super) async fn unload_if_idle(&self) -> bool {
            false
        }

        pub(super) async fn unload(&self) {}

        pub(super) async fn shutdown(&self) {}
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod engine {
    use super::{artifact, model::Tagger, text, Reason};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
    use std::time::{Duration, Instant};
    use tokio::sync::OwnedRwLockReadGuard;

    const THREADS: usize = 4;
    const SHUTDOWN_WAIT: Duration = Duration::from_secs(2);

    #[derive(Default)]
    struct Shared {
        slot: Mutex<Option<Tagger>>,
        ready: AtomicBool,
        failed: Mutex<Option<Reason>>,
        closed: AtomicBool,
        uses: AtomicU64,
    }

    #[derive(Clone, Default)]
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

        fn failed(&self) -> Option<Reason> {
            *self
                .failed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }

        fn latch_failed(&self, reason: Reason) -> Reason {
            *self
                .failed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_or_insert(reason)
        }

        fn clear_failed(&self) {
            *self
                .failed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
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
                let loaded = load(directory).map_err(|reason| self.latch_failed(reason))?;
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
        /// The runtime is checked before the model, and the install before a
        /// cold load; a runtime or load failure stays until the engine is unloaded.
        pub(super) async fn tag(
            &self,
            directory: &Path,
            input: &str,
            group: &str,
            protected: &[String],
            install_lease: OwnedRwLockReadGuard<()>,
        ) -> Result<String, Reason> {
            if self.0.closed.load(Ordering::SeqCst) {
                return Err(Reason::Denied);
            }
            if let Some(reason) = self.0.failed() {
                return Err(reason);
            }
            let shared = self.0.clone();
            let directory = directory.to_owned();
            let input = input.to_owned();
            let group = group.to_owned();
            let protected = protected.to_vec();
            let task = tokio::spawn(async move {
                let _install_lease = install_lease;
                if !shared.ready.load(Ordering::SeqCst) {
                    let runtime =
                        tokio::task::spawn_blocking(crate::parakeet::onnx::runtime::initialize)
                            .await;
                    if !matches!(runtime, Ok(Ok(()))) {
                        return Err(shared.latch_failed(Reason::Unsupported));
                    }
                    if !tokio::fs::try_exists(&directory).await.unwrap_or(false) {
                        return Err(Reason::Missing);
                    }
                    if !artifact::installed(&directory) {
                        return Err(Reason::Corrupt);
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

        pub(super) async fn unload_if_idle(&self) -> bool {
            let shared = self.0.clone();
            tokio::task::spawn_blocking(move || {
                shared.ready.load(Ordering::SeqCst) && shared.unload()
            })
            .await
            .unwrap_or(false)
        }

        pub(super) async fn unload(&self) {
            let shared = self.0.clone();
            shared.clear_failed();
            let _ = tokio::task::spawn_blocking(move || {
                let until = Instant::now() + SHUTDOWN_WAIT;
                while !shared.unload() && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(10));
                }
            })
            .await;
        }

        pub(super) async fn shutdown(&self) {
            self.0.closed.store(true, Ordering::SeqCst);
            self.unload().await;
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
