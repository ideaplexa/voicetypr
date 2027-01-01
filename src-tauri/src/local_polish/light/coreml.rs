//! macOS engine. Words, tokens, rendering and the guard stay in Rust; the
//! Core ML tagger runs in the Parakeet sidecar. The first request starts the
//! sidecar's load in the background and comes back warming, so a load never
//! holds the sidecar; the take asks again after a short pause until the model
//! answers or the take's budget runs out (it then keeps format.rs's text).
//! Once a take has run out of budget on a load, later takes wait at most
//! OVERDUE_WAIT for it, until one sees the model answer. The model is dropped
//! after the idle period this side names.
use super::{artifact, text, tokens, Reason};
use crate::parakeet::ParakeetManager;
use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tokenizers::Tokenizer;
#[cfg(test)]
use tokio::sync::oneshot;
use tokio::sync::OwnedRwLockReadGuard;
use tokio::time::Instant;

/// Pauses between requests while the sidecar loads: short, so a load that
/// ends inside the budget is seen soon; each request frees the sidecar again.
const WARMING_FIRST_PAUSE: Duration = Duration::from_millis(50);
const WARMING_LONGEST_PAUSE: Duration = Duration::from_millis(200);
/// How long a take waits on a load that already outlasted a take's whole
/// budget. A load that late is a compile from a cold disk, which runs for
/// seconds to minutes (a cached load answers in ~0.1 s, a compile from the
/// page cache in ~1 s), so a short wait only catches its end and keeps each
/// take near format.rs's speed; 150 ms fits three requests (0, 50, 150 ms).
const OVERDUE_WAIT: Duration = Duration::from_millis(150);

type Probs = (Vec<f32>, Vec<f32>);

/// When the take stops waiting: its deadline, or earlier if it gave up.
struct Wait<'a> {
    abandoned: &'a AtomicBool,
    deadline: Instant,
}

#[derive(Default)]
struct Shared {
    app: OnceLock<AppHandle>,
    tokenizer: Mutex<Option<Arc<Tokenizer>>>,
    failed: Mutex<Option<Reason>>,
    closed: AtomicBool,
    uses: AtomicU64,
    tagger_used: AtomicBool,
    unload_needed: AtomicBool,
    /// A take ran out of budget while the model was still loading.
    overdue: AtomicBool,
    #[cfg(test)]
    pause_next_run: Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
}

impl Shared {
    fn slot(&self) -> std::sync::MutexGuard<'_, Option<Arc<Tokenizer>>> {
        self.tokenizer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
}

#[derive(Clone, Default)]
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

    /// Test-only one-shot brake inside the detached engine task. It proves the
    /// task, not just the take's future, owns the install lease.
    #[cfg(test)]
    pub(super) fn pause_next_run_for_test(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (started, started_rx) = oneshot::channel();
        let (release_tx, release) = oneshot::channel();
        *self
            .0
            .pause_next_run
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((started, release));
        (started_rx, release_tx)
    }

    async fn clear_resident(&self) -> bool {
        if !self.0.tagger_used.load(Ordering::SeqCst) {
            self.0.unload_needed.store(false, Ordering::SeqCst);
            return true;
        }
        let Some(app) = self.0.app.get() else {
            return false;
        };
        let Some(parakeet) = app.try_state::<ParakeetManager>() else {
            log::warn!("Local Light unload could not reach the Parakeet manager");
            return false;
        };
        let unloaded = parakeet
            .unload_light(std::time::Duration::from_secs(2))
            .await;
        if unloaded {
            self.0.tagger_used.store(false, Ordering::SeqCst);
            self.0.unload_needed.store(false, Ordering::SeqCst);
        } else {
            log::warn!("Local Light sidecar did not unload its resident tagger");
        }
        unloaded
    }

    /// Runs detached, so a cold load outlives the take that started it and a
    /// late reply never retires the sidecar; a request still waiting for the
    /// sidecar when the take gives up is dropped there. The install is checked
    /// before a cold load; a load failure stays until the engine is unloaded.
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
        if self.0.unload_needed.load(Ordering::SeqCst) && !self.clear_resident().await {
            return Err(Reason::Repairing);
        }
        if let Some(reason) = self.0.failed() {
            return Err(reason);
        }
        let deadline = Instant::now() + super::BUDGET;
        let shared = self.0.clone();
        let directory = directory.to_owned();
        let input = input.to_owned();
        let group = group.to_owned();
        let protected = protected.to_vec();
        let gave_up = GaveUp::default();
        let abandoned = gave_up.0.clone();
        let task = tokio::spawn(async move {
            let _install_lease = install_lease;
            #[cfg(test)]
            {
                let pause = shared
                    .pause_next_run
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Some((started, release)) = pause {
                    let _ = started.send(());
                    let _ = release.await;
                }
            }
            let Some(app) = shared.app.get().cloned() else {
                return Err(Reason::Unsupported);
            };
            let wait = Wait {
                abandoned: &abandoned,
                deadline,
            };
            let result = run(&shared, &app, &directory, &input, &group, &protected, &wait).await;
            expire_when_idle(shared);
            result
        });
        let result = task.await.unwrap_or(Err(Reason::Crash));
        drop(gave_up);
        result
    }

    pub(super) async fn unload_if_idle(&self) -> bool {
        let tokenizer = self.0.slot().take().is_some();
        if !self.0.tagger_used.load(Ordering::SeqCst) {
            return tokenizer;
        }
        let Some(manager) = self
            .0
            .app
            .get()
            .and_then(|app| app.try_state::<ParakeetManager>())
        else {
            return tokenizer;
        };
        if !manager.unload_light(std::time::Duration::ZERO).await {
            return tokenizer;
        }
        self.0.tagger_used.store(false, Ordering::SeqCst);
        self.0.overdue.store(false, Ordering::SeqCst);
        true
    }

    pub(super) async fn unload(&self) {
        self.0.slot().take();
        self.0.clear_failed();
        self.0.overdue.store(false, Ordering::SeqCst);
        self.0.unload_needed.store(true, Ordering::SeqCst);
        let _ = self.clear_resident().await;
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
    wait: &Wait<'_>,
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
        .ok_or(Reason::Unsupported)?
        .inner();
    let (model, ids) = (&directory.join(artifact::WEIGHTS), &encoded.ids);
    shared.tagger_used.store(true, Ordering::SeqCst);
    let (punct, case) = probs_when_ready(&shared.overdue, wait, move || async move {
        match manager
            .light_probs(
                app,
                model.clone(),
                ids.clone(),
                super::super::IDLE_TIMEOUT.as_secs(),
                wait.abandoned,
            )
            .await
        {
            Ok(reply) => Ok(reply),
            Err(crate::parakeet::error::ParakeetError::SidecarError { code, .. })
                if code == "light_load_failed" =>
            {
                Err(shared.latch_failed(Reason::Corrupt))
            }
            Err(crate::parakeet::error::ParakeetError::Timeout { .. }) => Err(Reason::Timeout),
            Err(_) => Err(Reason::Crash),
        }
    })
    .await?;
    let probs = tokens::word_probs(encoded.positions, encoded.ids.len(), &punct, &case)
        .map_err(|_| Reason::BadReply)?;
    Ok(text::render(
        input, &words, &probs, thresholds, group, protected,
    ))
}

/// Asks until the model answers (None means it is still loading), pausing
/// 50, 100, then 200 ms between requests, and gives up with Warming when the
/// next answer could not come before the deadline. After a take has run out
/// of budget on this load (`overdue`), it waits at most OVERDUE_WAIT; the
/// first answer clears that.
async fn probs_when_ready<F, R>(
    overdue: &AtomicBool,
    wait: &Wait<'_>,
    mut request: F,
) -> Result<Probs, Reason>
where
    F: FnMut() -> R,
    R: Future<Output = Result<Option<Probs>, Reason>>,
{
    let late = overdue.load(Ordering::SeqCst);
    let until = if late {
        wait.deadline.min(Instant::now() + OVERDUE_WAIT)
    } else {
        wait.deadline
    };
    let mut pause = WARMING_FIRST_PAUSE;
    loop {
        if let Some(probs) = request().await? {
            overdue.store(false, Ordering::SeqCst);
            return Ok(probs);
        }
        if wait.abandoned.load(Ordering::SeqCst) {
            return Err(Reason::Warming);
        }
        if Instant::now() + pause > until {
            if !late {
                overdue.store(true, Ordering::SeqCst);
            }
            return Err(Reason::Warming);
        }
        tokio::time::sleep(pause).await;
        pause = (pause * 2).min(WARMING_LONGEST_PAUSE);
    }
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
        Some(None) => return Err(shared.latch_failed(Reason::Corrupt)),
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
            shared.overdue.store(false, Ordering::SeqCst);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUDGET: Duration = Duration::from_secs(3);

    fn wait(abandoned: &AtomicBool, deadline: Instant) -> Wait<'_> {
        Wait {
            abandoned,
            deadline,
        }
    }

    /// A sidecar whose load answers warming to the first `warm` requests.
    fn sidecar(
        warm: u64,
        asked: &AtomicU64,
    ) -> impl FnMut() -> std::future::Ready<Result<Option<Probs>, Reason>> + '_ {
        move || {
            let ready = asked.fetch_add(1, Ordering::SeqCst) >= warm;
            std::future::ready(Ok(ready.then(|| (vec![0.0; 7], vec![0.0; 4]))))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn local_light_take_is_polished_when_the_load_ends_inside_the_budget() {
        let (overdue, abandoned, asked) = (
            AtomicBool::default(),
            AtomicBool::default(),
            AtomicU64::default(),
        );
        let start = Instant::now();
        let reply = probs_when_ready(
            &overdue,
            &wait(&abandoned, start + BUDGET),
            sidecar(4, &asked),
        )
        .await;
        assert!(reply.is_ok());
        assert_eq!(asked.load(Ordering::SeqCst), 5);
        assert_eq!(start.elapsed(), Duration::from_millis(50 + 100 + 200 + 200));
        assert!(!overdue.load(Ordering::SeqCst));
    }

    #[tokio::test(start_paused = true)]
    async fn local_light_load_past_the_budget_keeps_the_formatted_text() {
        let (overdue, abandoned, asked) = (
            AtomicBool::default(),
            AtomicBool::default(),
            AtomicU64::default(),
        );
        let start = Instant::now();
        let reply = probs_when_ready(
            &overdue,
            &wait(&abandoned, start + BUDGET),
            sidecar(u64::MAX, &asked),
        )
        .await;
        assert_eq!(reply, Err(Reason::Warming));
        assert!(start.elapsed() <= BUDGET);
        assert!(overdue.load(Ordering::SeqCst));
    }

    #[tokio::test(start_paused = true)]
    async fn local_light_take_during_an_overdue_load_returns_within_the_bound() {
        let (overdue, abandoned, asked) = (
            AtomicBool::default(),
            AtomicBool::default(),
            AtomicU64::default(),
        );
        let still_loading = sidecar(u64::MAX, &asked);
        let first = probs_when_ready(
            &overdue,
            &wait(&abandoned, Instant::now() + BUDGET),
            still_loading,
        )
        .await;
        assert_eq!(first, Err(Reason::Warming));

        let (asked, start) = (AtomicU64::default(), Instant::now());
        let second = probs_when_ready(
            &overdue,
            &wait(&abandoned, start + BUDGET),
            sidecar(u64::MAX, &asked),
        )
        .await;
        assert_eq!(second, Err(Reason::Warming));
        assert!(start.elapsed() <= OVERDUE_WAIT);
        assert_eq!(asked.load(Ordering::SeqCst), 3);

        let asked = AtomicU64::default();
        let loaded = probs_when_ready(
            &overdue,
            &wait(&abandoned, Instant::now() + BUDGET),
            sidecar(0, &asked),
        )
        .await;
        assert!(loaded.is_ok());
        assert!(
            !overdue.load(Ordering::SeqCst),
            "the next load gets the whole budget again"
        );
    }

    #[tokio::test]
    async fn clear_resident_without_an_app_preserves_the_unload_request() {
        let engine = Engine::default();
        engine.0.tagger_used.store(true, Ordering::SeqCst);
        engine.0.unload_needed.store(true, Ordering::SeqCst);

        assert!(!engine.clear_resident().await);
        assert!(engine.0.unload_needed.load(Ordering::SeqCst));
        assert!(engine.0.tagger_used.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn unload_clears_the_failure_latch_and_overdue_load_state() {
        let engine = Engine::default();
        engine.0.latch_failed(Reason::Corrupt);
        engine.0.overdue.store(true, Ordering::SeqCst);
        let install = Arc::new(tokio::sync::RwLock::new(()));
        let directory = std::path::Path::new("/definitely/missing/local-light");

        let first = engine
            .tag(
                directory,
                "hello",
                "general",
                &[],
                install.clone().read_owned().await,
            )
            .await;
        assert_eq!(first, Err(Reason::Corrupt));

        engine.unload().await;
        assert_eq!(engine.0.failed(), None);
        assert!(!engine.0.overdue.load(Ordering::SeqCst));

        let retry = engine
            .tag(
                directory,
                "hello",
                "general",
                &[],
                install.read_owned().await,
            )
            .await;
        assert_eq!(
            retry,
            Err(Reason::Unsupported),
            "the retry reaches the normal engine checks instead of the stale latch"
        );
    }
}
