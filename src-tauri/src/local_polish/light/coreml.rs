//! macOS engine. Words, tokens, rendering and the guard stay in Rust; the
//! Core ML tagger runs in the Parakeet sidecar. The first request starts the
//! sidecar's load in the background and comes back warming, so a load never
//! holds the sidecar; the take asks again after a short pause until the model
//! answers or the take's budget runs out (it then keeps format.rs's text). The
//! model is dropped after the idle period this side names.
use super::{artifact, text, tokens, Reason};
use crate::parakeet::ParakeetManager;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tokenizers::Tokenizer;

/// Pauses between requests while the sidecar loads: short, so a load that
/// ends inside the budget is seen soon; each request frees the sidecar again.
const WARMING_FIRST_PAUSE: Duration = Duration::from_millis(50);
const WARMING_LONGEST_PAUSE: Duration = Duration::from_millis(200);

#[derive(Default)]
struct Shared {
    app: OnceLock<AppHandle>,
    tokenizer: Mutex<Option<Arc<Tokenizer>>>,
    failed: OnceLock<Reason>,
    closed: AtomicBool,
    uses: AtomicU64,
}

impl Shared {
    fn slot(&self) -> std::sync::MutexGuard<'_, Option<Arc<Tokenizer>>> {
        self.tokenizer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[derive(Default)]
pub(super) struct Engine(Arc<Shared>);

/// Set when the take stops waiting: its future was dropped on a timeout or
/// cancel before the reply came.
#[derive(Default)]
struct GaveUp(Arc<AtomicBool>);

impl Drop for GaveUp {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl Engine {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Without the app there is no sidecar, and every take says Unsupported.
    pub(super) fn connect(&self, app: AppHandle) {
        let _ = self.0.app.set(app);
    }

    /// Runs detached, so a cold load outlives the take that started it and a
    /// late reply never retires the sidecar; a request still waiting for the
    /// sidecar when the take gives up is dropped there. The install is checked
    /// before a cold load; a load failure stays for the process.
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
        let Some(app) = self.0.app.get().cloned() else {
            return Err(Reason::Unsupported);
        };
        let shared = self.0.clone();
        let directory = directory.to_owned();
        let input = input.to_owned();
        let group = group.to_owned();
        let protected = protected.to_vec();
        let gave_up = GaveUp::default();
        let abandoned = gave_up.0.clone();
        let task = tokio::spawn(async move {
            let result = run(
                &shared, &app, &directory, &input, &group, &protected, &abandoned,
            )
            .await;
            expire_when_idle(shared);
            result
        });
        let result = task.await.unwrap_or(Err(Reason::Crash));
        drop(gave_up);
        result
    }

    pub(super) async fn shutdown(&self) {
        self.0.closed.store(true, Ordering::SeqCst);
        self.0.slot().take();
    }
}

async fn run(
    shared: &Shared,
    app: &AppHandle,
    directory: &Path,
    input: &str,
    group: &str,
    protected: &[String],
    abandoned: &AtomicBool,
) -> Result<String, Reason> {
    let thresholds = artifact::thresholds().ok_or(Reason::Corrupt)?;
    if !tokio::fs::try_exists(directory).await.unwrap_or(false) {
        return Err(Reason::Missing);
    }
    let words = text::split_words(input);
    if words.is_empty() {
        return Ok(text::render(
            input,
            &words,
            &[],
            thresholds,
            group,
            protected,
        ));
    }
    let tokenizer = tokenizer(shared, directory).await?;
    let encoded = {
        let (input, words) = (input.to_owned(), words.clone());
        tokio::task::spawn_blocking(move || tokens::encode(&tokenizer, &input, &words))
            .await
            .map_err(|_| Reason::Crash)?
            .map_err(|_| Reason::BadReply)?
    };
    let manager = app
        .try_state::<ParakeetManager>()
        .ok_or(Reason::Unsupported)?;
    let mut pause = WARMING_FIRST_PAUSE;
    let (punct, case) = loop {
        let reply = manager
            .light_probs(
                app,
                directory.join(artifact::WEIGHTS),
                encoded.ids.clone(),
                super::super::IDLE_TIMEOUT.as_secs(),
                abandoned,
            )
            .await;
        match reply {
            Ok(Some(probs)) => break probs,
            Ok(None) => {
                tokio::time::sleep(pause).await;
                if abandoned.load(Ordering::SeqCst) {
                    return Err(Reason::Warming);
                }
                pause = (pause * 2).min(WARMING_LONGEST_PAUSE);
            }
            Err(crate::parakeet::error::ParakeetError::SidecarError { code, .. })
                if code == "light_load_failed" =>
            {
                return Err(*shared.failed.get_or_init(|| Reason::Corrupt));
            }
            Err(crate::parakeet::error::ParakeetError::Timeout { .. }) => {
                return Err(Reason::Timeout)
            }
            Err(_) => return Err(Reason::Crash),
        }
    };
    let probs = tokens::word_probs(encoded.positions, encoded.ids.len(), &punct, &case)
        .map_err(|_| Reason::BadReply)?;
    Ok(text::render(
        input, &words, &probs, thresholds, group, protected,
    ))
}

/// The tokenizer; a cold load first checks the install.
async fn tokenizer(shared: &Shared, directory: &Path) -> Result<Arc<Tokenizer>, Reason> {
    if let Some(tokenizer) = shared.slot().clone() {
        return Ok(tokenizer);
    }
    let directory = directory.to_owned();
    let loaded = tokio::task::spawn_blocking(move || {
        artifact::installed(&directory)
            .then(|| Tokenizer::from_file(directory.join(artifact::TOKENIZER)).ok())
    })
    .await
    .map_err(|_| Reason::Crash)?;
    let loaded = match loaded {
        None => return Err(Reason::Corrupt),
        Some(None) => return Err(*shared.failed.get_or_init(|| Reason::Corrupt)),
        Some(Some(tokenizer)) => Arc::new(tokenizer),
    };
    Ok(shared.slot().get_or_insert(loaded).clone())
}

fn expire_when_idle(shared: Arc<Shared>) {
    let use_id = shared.uses.fetch_add(1, Ordering::SeqCst) + 1;
    tokio::spawn(async move {
        tokio::time::sleep(super::super::IDLE_TIMEOUT).await;
        if shared.uses.load(Ordering::SeqCst) == use_id {
            shared.slot().take();
        }
    });
}
