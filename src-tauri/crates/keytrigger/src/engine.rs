//! Engine orchestration: a backend [`KeyEventSource`] thread feeds normalized
//! events over a channel to a dispatcher thread that owns the [`Matcher`] and
//! invokes the caller's `on_event`. No lock is ever taken on the OS-callback
//! path — backends only send on the channel.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use parking_lot::Mutex;

use crate::backend::platform_source;
use crate::matcher::Matcher;
use crate::types::{
    EngineError, KeyPhase, KeySpec, ModSet, NamedKey, RawKeyEvent, Trigger, TriggerEvent, TriggerId,
};

/// Messages flowing to the dispatcher thread. Raw events and control messages
/// share one channel so they are processed in order.
pub enum Msg {
    Raw(RawKeyEvent),
    MissedUp(KeySpec),
    Fallback(TriggerEvent, u64),
    Control(Control),
}

/// Out-of-band control for the dispatcher.
pub enum Control {
    SecureInput(bool),
    ReconfigureFallback,
    /// These registered shortcuts were replaced or removed: release them if
    /// held. Other registrations, and holds made through them, carry on.
    ReleaseFallback(Vec<TriggerId>),
    /// Event stream had a gap (tap re-enabled / session transition): reset the
    /// matcher, synthesizing `Released` for any active trigger.
    ReEnable,
    /// The event source returned without a stop request (sent by the engine's
    /// source-thread wrapper, not by backends): reset the matcher like
    /// `ReEnable`, then tell the host so it can restart the engine.
    SourceExited,
    /// Sent by a backend right before its `run` returns on purpose so the
    /// host reinstalls it (Windows: input came back to the user's desktop or
    /// the machine woke, and the OS may have dropped the hook silently). The
    /// exit that follows is reported as [`SourceExit::Reinstall`].
    Reinstall,
    /// Swap the binding set.
    SetBindings(Vec<(TriggerId, Trigger)>),
    /// Hold every trigger (true) or give them back (false). While held, no key
    /// is swallowed and every press is dropped; see [`TriggerEngine::set_held`].
    Hold(bool),
    /// The OS hook matched (and swallowed) a configured chord. Diagnostic only:
    /// logged here, off the hook callback's time budget.
    ChordMatched,
    /// Reset the matcher and stop the dispatcher loop.
    Stop,
    /// Tests only: acknowledged in channel order, touching nothing, so a test
    /// knows every earlier message has been handled.
    #[cfg(test)]
    Fence(Sender<()>),
}

/// One-shot readiness signal a backend fires once its loop is live (so `start`
/// does not race the OS hook/tap installation).
pub struct ReadySignal {
    tx: Sender<Result<(), String>>,
    /// Disconnected once the starter has decided the start's outcome.
    decided: mpsc::Receiver<()>,
}

impl ReadySignal {
    /// Signal that the backend loop is live and receiving events. Returns once
    /// the start has been decided, so a source that ends right after (a
    /// reinstall) ends a running engine and its exit is reported, not taken
    /// for a failed start.
    pub fn ok(self) {
        if self.tx.send(Ok(())).is_ok() {
            let _ = self.decided.recv();
        }
    }
    /// Signal that the backend failed to start; surfaced as `EngineError`.
    pub fn err(self, msg: impl Into<String>) {
        let _ = self.tx.send(Err(msg.into()));
    }
}

/// The set of key/modifier combinations the engine currently CONSUMES
/// (swallows) at the OS level, shared lock-free with the event source via an
/// [`ArcSwap`]. It is derived from the active [`Trigger::ComboExact`] and
/// [`Trigger::SingleKey`] bindings, but binding swaps intentionally bias it to
/// a subset of the matcher's bindings so a race passes through instead of
/// consuming without a matching trigger. The pure [`ConsumeSet::consumes`]
/// predicate runs on the hot OS-callback path with no lock.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConsumeSet {
    /// `(mods, key)` combos consumed on an exact-modifier key-down.
    pub combos: Vec<(ModSet, KeySpec)>,
    /// Bare keys consumed only when NO modifiers are held.
    pub singles: Vec<KeySpec>,
}
/// Whether `key` is a bare (side-specific) modifier key. Such keys must NEVER be
/// swallowed at the OS level: consuming Control/Shift/Alt/Win would globally
/// break shortcuts like Ctrl+C/V. The OS backends additionally guard modifier
/// virtual-key codes at the hook, but excluding bare-modifier `SingleKey`
/// bindings here ensures the matcher's own consume set cannot resurrect the bug
/// via a stray binding.
fn is_modifier_key(key: KeySpec) -> bool {
    matches!(
        key,
        KeySpec::Named(NamedKey::AltLeft)
            | KeySpec::Named(NamedKey::AltRight)
            | KeySpec::Named(NamedKey::ControlLeft)
            | KeySpec::Named(NamedKey::ControlRight)
            | KeySpec::Named(NamedKey::MetaLeft)
            | KeySpec::Named(NamedKey::MetaRight)
            | KeySpec::Named(NamedKey::ShiftLeft)
            | KeySpec::Named(NamedKey::ShiftRight)
    )
}

impl ConsumeSet {
    /// Build the consume set from a binding list (ignores non-consuming triggers).
    pub fn from_bindings(bindings: &[(TriggerId, Trigger)]) -> Self {
        let mut combos = Vec::new();
        let mut singles = Vec::new();
        for (_, trig) in bindings {
            match trig {
                Trigger::ComboExact { mods, key } => combos.push((*mods, *key)),
                // Belt-and-suspenders: a bare-modifier SingleKey never enters
                // the consume set. Consuming Control/Shift/Alt/Win would
                // globally break Ctrl+C/V etc.; the OS backends also guard
                // modifier VKs at the hook, but filtering here means a stray
                // bare-modifier binding can't be swallowed even transiently.
                Trigger::SingleKey { key } if !is_modifier_key(*key) => {
                    singles.push(*key);
                }
                _ => {}
            }
        }
        Self { combos, singles }
    }

    /// Keep only specs that are consumed by both sets.
    ///
    /// Used during binding swaps to shrink the live OS-level consume set before
    /// the dispatcher installs the new matcher: removed specs stop being
    /// swallowed immediately, while newly-added specs remain pass-through until
    /// the matcher is ready to fire them.
    pub fn intersect(&self, other: &Self) -> Self {
        let combos = self
            .combos
            .iter()
            .copied()
            .filter(|combo| other.combos.contains(combo))
            .collect();
        let singles = self
            .singles
            .iter()
            .copied()
            .filter(|key| other.singles.contains(key))
            .collect();
        Self { combos, singles }
    }

    /// Pure consume predicate (no I/O): consume iff an exact `(mods, key)` combo
    /// matches, or a single key matches with zero modifiers held. Superset
    /// modifiers, modifier-qualified single keys, and everything else pass
    /// through unconsumed.
    pub fn consumes(&self, key: KeySpec, mods: ModSet) -> bool {
        if self.combos.iter().any(|(m, k)| *k == key && *m == mods) {
            return true;
        }
        mods.is_empty() && self.singles.contains(&key)
    }
}

/// A source of raw key events (an OS backend, or a test mock).
pub trait KeyEventSource: Send + Sync {
    /// Run the event loop until [`KeyEventSource::request_stop`]; send events on
    /// `tx` and call `ready.ok()` (or `ready.err(..)`) when the loop is live or
    /// has failed to start. `consume` is the lock-free consume set derived from
    /// the matcher's binding set: the source consumes (swallows) any OS event
    /// whose `(key, mods)` the predicate accepts, so combo/single-key triggers
    /// do not reach the focused application; everything else passes through
    /// untouched. During swaps this may be a conservative subset so removed
    /// bindings pass through instead of being swallowed without a match.
    fn run(&self, tx: Sender<Msg>, ready: ReadySignal, consume: Arc<ArcSwap<ConsumeSet>>);
    /// Ask the running loop to terminate (from another thread).
    fn request_stop(&self);
}

/// A scripted source for tests: emits a fixed sequence of messages, then parks
/// until stopped.
pub struct MockSource {
    script: Mutex<Option<Vec<(Msg, Duration)>>>,
    stop: AtomicBool,
}

impl MockSource {
    pub fn new(script: Vec<(Msg, Duration)>) -> Self {
        Self {
            script: Mutex::new(Some(script)),
            stop: AtomicBool::new(false),
        }
    }
}

impl KeyEventSource for MockSource {
    fn run(&self, tx: Sender<Msg>, ready: ReadySignal, _consume: Arc<ArcSwap<ConsumeSet>>) {
        ready.ok();
        let script = self.script.lock().take().unwrap_or_default();
        for (msg, delay) in script {
            if self.stop.load(Ordering::Relaxed) {
                return;
            }
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
            if tx.send(msg).is_err() {
                return;
            }
        }
        while !self.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn request_stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// What the host can observe about the engine's event source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineHealth {
    /// Never started, or stopped on request.
    Stopped,
    /// `start` is waiting for the backend to become ready.
    Starting,
    /// The backend is live and delivering events.
    Running,
    /// `start` failed; the backend's start error.
    Failed(String),
    /// The event source ended without a stop request (for example the Windows
    /// hook's message pump quit). `start` can run again.
    Exited,
}

/// Engine health plus the start it belongs to. Each start and stop begins a
/// new epoch, so a late report from an older source thread cannot overwrite
/// the state of a newer one.
#[derive(Debug)]
struct HealthCell {
    epoch: u64,
    state: EngineHealth,
}

impl HealthCell {
    fn begin_start(&mut self) -> u64 {
        self.epoch += 1;
        self.state = EngineHealth::Starting;
        self.epoch
    }

    /// The backend signalled ready. False if the source already exited:
    /// `start` must then fail instead of publishing Running.
    fn ready(&mut self, epoch: u64) -> bool {
        if epoch == self.epoch && self.state == EngineHealth::Starting {
            self.state = EngineHealth::Running;
            true
        } else {
            false
        }
    }

    fn failed(&mut self, epoch: u64, reason: String) {
        if epoch == self.epoch {
            self.state = EngineHealth::Failed(reason);
        }
    }

    /// The source thread's `run` returned. True only when a published
    /// (Running) engine lost its source; an exit while still Starting is left
    /// for `start` to fail on.
    fn source_exited(&mut self, epoch: u64) -> bool {
        if epoch != self.epoch {
            return false;
        }
        match self.state {
            EngineHealth::Running => {
                self.state = EngineHealth::Exited;
                true
            }
            EngineHealth::Starting => {
                self.state = EngineHealth::Exited;
                false
            }
            _ => false,
        }
    }

    fn stopped(&mut self) {
        self.epoch += 1;
        self.state = EngineHealth::Stopped;
    }
}

/// Why an event source's `run` returned without a stop request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceExit {
    /// It died: restart within the host's budget.
    Unexpected,
    /// It ended itself to be reinstalled ([`Control::Reinstall`]).
    Reinstall,
}

/// Host callbacks, invoked on the dispatcher thread. They must return quickly
/// and never call `start`/`stop`/`restart_after_exit` (those join the
/// dispatcher); hand such work to another thread.
pub struct EngineCallbacks {
    /// Secure Input changed (macOS).
    pub on_secure_input: Box<dyn Fn(crate::SecureInputState) + Send>,
    /// The event source of the start with this epoch exited without a stop
    /// request, and why.
    pub on_source_exited: Box<dyn Fn(u64, SourceExit) + Send>,
    /// Key-ups may be lost (the source died, the tap was re-enabled after a
    /// gap, or the engine is stopping). Called before the reset that
    /// synthesizes `Released` for every active trigger, so the host can end
    /// what was held without taking those releases for the user's key-ups.
    pub on_key_ups_lost: Box<dyn Fn() + Send>,
    pub on_key_up_lost: Box<dyn Fn(&str) + Send>,
}

impl Default for EngineCallbacks {
    fn default() -> Self {
        Self {
            on_secure_input: Box::new(|_| {}),
            on_source_exited: Box::new(|_, _| {}),
            on_key_ups_lost: Box::new(|| {}),
            on_key_up_lost: Box::new(|_| {}),
        }
    }
}

/// The result of a start, with the epoch it belongs to (the running start's
/// epoch for `AlreadyRunning`).
pub struct StartOutcome {
    pub epoch: u64,
    pub result: Result<(), EngineError>,
}

/// Whether a restart after an unexpected exit was let in.
pub enum RestartOutcome {
    /// The engine was started or stopped since that exit, or the app is
    /// exiting: nothing was done.
    NotAdmitted,
    /// A start was attempted.
    Admitted(StartOutcome),
}

/// How long `stop` waits for each engine thread before giving up on it.
const JOIN_TIMEOUT: Duration = Duration::from_secs(2);

struct Inner {
    tx: Sender<Msg>,
    source: Arc<dyn KeyEventSource>,
    dispatcher: JoinHandle<()>,
    source_thread: JoinHandle<()>,
}

/// The trigger engine. One instance per process.
pub struct TriggerEngine {
    /// Serializes start, stop and restart admission (and the joins they do)
    /// without holding `inner`, which host callbacks may take.
    lifecycle: Mutex<()>,
    inner: Mutex<Option<Inner>>,
    pending: Mutex<Vec<(TriggerId, Trigger)>>,
    health: Arc<Mutex<HealthCell>>,
    /// Set once the app is exiting: no further start is admitted.
    closed: AtomicBool,
    /// Threads a bounded stop gave up on. No new engine starts while one is
    /// alive: it may still swallow keys or call the host.
    zombies: Mutex<Vec<JoinHandle<()>>>,
    consume: Arc<ArcSwap<ConsumeSet>>,
    /// The latest requested hold and the running dispatcher's queue. It
    /// outlives a stop and a restart, and every consume writer publishes under
    /// its lock, so no writer can publish bindings over a newer hold.
    held: Arc<Mutex<HoldState>>,
    secure_input: Arc<AtomicU64>,
}

impl Default for TriggerEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl TriggerEngine {
    pub fn new() -> Self {
        Self {
            lifecycle: Mutex::new(()),
            inner: Mutex::new(None),
            pending: Mutex::new(Vec::new()),
            health: Arc::new(Mutex::new(HealthCell {
                epoch: 0,
                state: EngineHealth::Stopped,
            })),
            closed: AtomicBool::new(false),
            zombies: Mutex::new(Vec::new()),
            consume: Arc::new(ArcSwap::from_pointee(ConsumeSet::default())),
            held: Arc::new(Mutex::new(HoldState::default())),
            secure_input: Arc::new(AtomicU64::new(0)),
        }
    }

    /// True only while a started backend is live; false after an unexpected
    /// source exit, so callers that rely on the event stream fail closed.
    pub fn is_running(&self) -> bool {
        self.health() == EngineHealth::Running
    }

    /// A receipt cannot trust the key count across a gap in observation.
    pub fn running_epoch(&self) -> Option<u64> {
        let health = self.health.lock();
        (health.state == EngineHealth::Running).then_some(health.epoch)
    }

    pub fn health(&self) -> EngineHealth {
        self.health.lock().state.clone()
    }

    /// The app is exiting: refuse any later start or restart. Lock-free, so
    /// it never waits on a start in progress.
    pub fn close_for_exit(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }

    pub fn secure_input_state(&self) -> crate::SecureInputState {
        crate::SecureInputState::unpack(self.secure_input.load(Ordering::SeqCst))
    }

    /// Registered shortcuts enter the SAME serialized dispatcher as tap events.
    pub fn fallback_event(&self, event: TriggerEvent, epoch: u64) {
        if let Some(inner) = self.inner.lock().as_ref() {
            let _ = inner.tx.send(Msg::Fallback(event, epoch));
        }
    }

    pub fn reconfigure_fallback(&self) {
        if let Some(inner) = self.inner.lock().as_ref() {
            let _ = inner.tx.send(Msg::Control(Control::ReconfigureFallback));
        }
    }

    pub fn release_fallback(&self, ids: Vec<TriggerId>) {
        if let Some(inner) = self.inner.lock().as_ref() {
            let _ = inner.tx.send(Msg::Control(Control::ReleaseFallback(ids)));
        }
    }

    pub fn start_with_secure_input(
        &self,
        on_event: impl Fn(TriggerEvent) + Send + 'static,
        on_secure_input: impl Fn(crate::SecureInputState) + Send + 'static,
    ) -> Result<(), EngineError> {
        self.start_with_source_and_status(Arc::from(platform_source()), on_event, on_secure_input)
    }

    /// Start with the platform backend and the host callbacks.
    pub fn start_supervised(
        &self,
        on_event: impl Fn(TriggerEvent) + Send + 'static,
        callbacks: EngineCallbacks,
    ) -> StartOutcome {
        let _lifecycle = self.lifecycle.lock();
        self.start_locked(
            &mut || true,
            Arc::from(platform_source()),
            on_event,
            callbacks,
        )
        .unwrap_or_else(|| self.closed_outcome())
    }

    /// Restart after the source of start `exited_epoch` exited. Admitted only
    /// if nothing started or stopped the engine since that exit and the app is
    /// not exiting; decided under the same lock as start and stop.
    ///
    /// `admit` is the host's restart budget: called under that lock right
    /// before the new start (so a replacement that dies at once already sees
    /// it charged); returning false refuses the restart.
    pub fn restart_after_exit(
        &self,
        exited_epoch: u64,
        admit: impl FnOnce() -> bool,
        on_event: impl Fn(TriggerEvent) + Send + 'static,
        callbacks: EngineCallbacks,
    ) -> RestartOutcome {
        self.restart_with_source(
            exited_epoch,
            admit,
            Arc::from(platform_source()),
            on_event,
            callbacks,
        )
    }

    fn restart_with_source(
        &self,
        exited_epoch: u64,
        admit: impl FnOnce() -> bool,
        source: Arc<dyn KeyEventSource>,
        on_event: impl Fn(TriggerEvent) + Send + 'static,
        callbacks: EngineCallbacks,
    ) -> RestartOutcome {
        let _lifecycle = self.lifecycle.lock();
        {
            let cell = self.health.lock();
            if cell.epoch != exited_epoch || cell.state != EngineHealth::Exited {
                return RestartOutcome::NotAdmitted;
            }
        }
        let mut admit = Some(admit);
        match self.start_locked(
            &mut || admit.take().is_some_and(|admit| admit()),
            source,
            on_event,
            callbacks,
        ) {
            Some(outcome) => RestartOutcome::Admitted(outcome),
            None => RestartOutcome::NotAdmitted,
        }
    }

    /// Set (or replace) the active bindings. Safe to call before `start` (stored
    /// and applied on start) or while running (applied in-order with events).
    ///
    /// The OS callback decides pass-through/consume synchronously from
    /// `self.consume`, while the matcher sees the queued raw event later on the
    /// dispatcher. Before queuing a live swap, shrink consume to
    /// `current ∩ next`: removed bindings become pass-through immediately, and
    /// additions are not consumed until the dispatcher has installed the matcher.
    pub fn set_bindings(&self, bindings: Vec<(TriggerId, Trigger)>) {
        *self.pending.lock() = bindings.clone();
        if let Some(inner) = self.inner.lock().as_ref() {
            let next_consume = ConsumeSet::from_bindings(&bindings);
            let shrunk = self.consume.load().intersect(&next_consume);
            publish_consume(&self.consume, &self.held, shrunk);
            let _ = inner.tx.send(Msg::Control(Control::SetBindings(bindings)));
        }
    }

    /// Hold every trigger while the app captures keys itself, or release them.
    ///
    /// Holding empties the consume set at once, so every key reaches the focused
    /// window, and the dispatcher drops each press it sees from then on, in order
    /// with the raw events. A release follows its press: a press made before the
    /// hold still releases, and a press taken by the hold never fires its release.
    /// Bindings are consumed again once the dispatcher has processed the release.
    /// The hold is queued before the consume set is emptied, so a key-down in
    /// between is swallowed and then dropped rather than passed through and fired.
    /// A hold requested while stopped applies when the engine starts.
    /// A start takes the dispatcher's first hold under the same lock that
    /// hands this method its queue, so a change while the engine starts or
    /// restarts is queued, never lost.
    pub fn set_held(&self, held: bool) {
        let mut hold = self.held.lock();
        hold.requested = held;
        if let Some(tx) = hold.tx.as_ref() {
            let _ = tx.send(Msg::Control(Control::Hold(held)));
        }
        if held {
            self.consume.store(Arc::new(ConsumeSet::default()));
        }
    }

    pub fn is_held(&self) -> bool {
        self.held.lock().requested
    }

    /// Whether the OS hook would swallow this key-down right now.
    pub fn consumes(&self, key: KeySpec, mods: ModSet) -> bool {
        self.consume.load().consumes(key, mods)
    }

    /// Start with the platform backend.
    pub fn start(
        &self,
        on_event: impl Fn(TriggerEvent) + Send + 'static,
    ) -> Result<(), EngineError> {
        self.start_with_source(Arc::from(platform_source()), on_event)
    }

    /// Start with an explicit source (used by the platform `start` and by tests).
    pub fn start_with_source(
        &self,
        source: Arc<dyn KeyEventSource>,
        on_event: impl Fn(TriggerEvent) + Send + 'static,
    ) -> Result<(), EngineError> {
        self.start_with_source_and_status(source, on_event, |_| {})
    }

    pub fn start_with_source_and_status(
        &self,
        source: Arc<dyn KeyEventSource>,
        on_event: impl Fn(TriggerEvent) + Send + 'static,
        on_secure_input: impl Fn(crate::SecureInputState) + Send + 'static,
    ) -> Result<(), EngineError> {
        let _lifecycle = self.lifecycle.lock();
        self.start_locked(
            &mut || true,
            source,
            on_event,
            EngineCallbacks {
                on_secure_input: Box::new(on_secure_input),
                ..EngineCallbacks::default()
            },
        )
        .unwrap_or_else(|| self.closed_outcome())
        .result
    }

    /// Start under the held lifecycle lock. Joins never hold `inner`.
    /// The one admission point: after reaping an exited engine, a closed
    /// engine (app exiting) or a refusing `admit` returns None and nothing
    /// starts. A start admitted before `close_for_exit` may still finish.
    fn start_locked(
        &self,
        admit: &mut dyn FnMut() -> bool,
        source: Arc<dyn KeyEventSource>,
        on_event: impl Fn(TriggerEvent) + Send + 'static,
        callbacks: EngineCallbacks,
    ) -> Option<StartOutcome> {
        let exited = {
            let mut guard = self.inner.lock();
            let cell = self.health.lock();
            if cell.state == EngineHealth::Running {
                return Some(StartOutcome {
                    epoch: cell.epoch,
                    result: Err(EngineError::AlreadyRunning),
                });
            }
            guard.take()
        };
        // A source that exited leaves its threads behind: reap them first.
        if let Some(old) = exited {
            self.shut_down(old);
        }
        if self.closed.load(Ordering::SeqCst) || !admit() {
            return None;
        }
        let epoch = self.health.lock().begin_start();
        if self.zombies_alive() {
            return Some(self.fail(
                epoch,
                "a previous engine thread is still running".to_string(),
            ));
        }
        let EngineCallbacks {
            on_secure_input,
            on_source_exited,
            on_key_ups_lost,
            on_key_up_lost,
        } = callbacks;

        let (tx, rx) = mpsc::channel::<Msg>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        let initial = self.pending.lock().clone();
        let initial_bindings = initial.clone();
        let consume_for_dispatch = Arc::clone(&self.consume);
        let consume_for_source = Arc::clone(&self.consume);
        let held_requested = Arc::clone(&self.held);
        let initially_held = {
            let mut hold = self.held.lock();
            hold.tx = Some(tx.clone());
            hold.requested
        };
        let secure_input = Arc::clone(&self.secure_input);

        let dispatcher = std::thread::Builder::new()
            .name("keytrigger-dispatch".into())
            .spawn(move || {
                let mut matcher = Matcher::new();
                let mut gate = crate::secure_input::SecureInputGate::new(
                    crate::SecureInputState::unpack(secure_input.load(Ordering::SeqCst)),
                );
                let mut emit = |te: TriggerEvent| {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_event(te)));
                };
                let mut bindings_consume = ConsumeSet::from_bindings(&initial);
                matcher.set_bindings(initial, &mut emit);
                let mut held = initially_held;
                if !held {
                    publish_consume(
                        &consume_for_dispatch,
                        &held_requested,
                        bindings_consume.clone(),
                    );
                }
                let mut taken = HashSet::new();
                let mut exit = SourceExit::Unexpected;
                while let Ok(msg) = rx.recv() {
                    let mut filtered = |te: TriggerEvent| {
                        if passes_hold(held, &mut taken, &te) {
                            emit(te);
                        }
                    };
                    match msg {
                        Msg::Raw(ev) => {
                            if gate.accepts_raw() {
                                matcher.handle(ev, Instant::now(), &mut filtered);
                            }
                        }
                        Msg::MissedUp(key) => {
                            if gate.accepts_raw() {
                                matcher.missed_up(key, &mut |event| {
                                    if event.phase == KeyPhase::Released
                                        && passes_hold(held, &mut taken, &event)
                                    {
                                        on_key_up_lost(&event.id);
                                        emit(event);
                                    }
                                });
                            }
                        }
                        // A registered-hotkey press while held is dropped before
                        // the gate, so it never owns its id after the hold; a
                        // release still ends a press made before the hold.
                        Msg::Fallback(ev, _) if held && ev.phase == KeyPhase::Pressed => {}
                        Msg::Fallback(ev, epoch) => {
                            if gate.accepts_fallback(&ev, epoch) {
                                filtered(ev);
                            }
                        }
                        Msg::Control(Control::SecureInput(enabled)) => {
                            if gate.transition(enabled) {
                                secure_input.store(gate.state.packed(), Ordering::SeqCst);
                                // Host clears hold ownership and requests an immediate
                                // stop BEFORE synthetic releases can queue a user post-roll.
                                on_secure_input(gate.state);
                                matcher.reset(&mut filtered);
                                gate.release_all(&mut filtered);
                            }
                        }
                        Msg::Control(Control::ReconfigureFallback) => {
                            if gate.reconfigure() {
                                secure_input.store(gate.state.packed(), Ordering::SeqCst);
                                on_secure_input(gate.state);
                                matcher.reset(&mut filtered);
                                gate.release_all(&mut filtered);
                            }
                        }
                        Msg::Control(Control::ReleaseFallback(ids)) => {
                            gate.release(&ids, &mut filtered);
                        }
                        Msg::Control(Control::SetBindings(b)) => {
                            bindings_consume = ConsumeSet::from_bindings(&b);
                            matcher.set_bindings(b, &mut filtered);
                            // Matcher first, consume second: additions become
                            // swallowable only after they can fire.
                            if !held {
                                publish_consume(
                                    &consume_for_dispatch,
                                    &held_requested,
                                    bindings_consume.clone(),
                                );
                            }
                        }
                        Msg::Control(Control::Hold(next)) => {
                            held = next;
                            // A tap begun on one side of the boundary must not
                            // complete on the other.
                            matcher.forget_taps();
                            if held {
                                consume_for_dispatch.store(Arc::new(ConsumeSet::default()));
                            } else {
                                publish_consume(
                                    &consume_for_dispatch,
                                    &held_requested,
                                    bindings_consume.clone(),
                                );
                            }
                        }
                        Msg::Control(Control::ReEnable) => {
                            on_key_ups_lost();
                            matcher.reset(&mut filtered);
                        }
                        Msg::Control(Control::Reinstall) => exit = SourceExit::Reinstall,
                        Msg::Control(Control::SourceExited) => {
                            on_key_ups_lost();
                            matcher.reset(&mut filtered);
                            on_source_exited(epoch, exit);
                        }
                        Msg::Control(Control::ChordMatched) => {
                            log::debug!("keytrigger: configured chord matched at the hook");
                        }
                        #[cfg(test)]
                        Msg::Control(Control::Fence(ack)) => {
                            let _ = ack.send(());
                        }
                        Msg::Control(Control::Stop) => {
                            if gate.transition(false) {
                                secure_input.store(gate.state.packed(), Ordering::SeqCst);
                                on_secure_input(gate.state);
                            }
                            on_key_ups_lost();
                            matcher.reset(&mut filtered);
                            gate.release_all(&mut filtered);
                            break;
                        }
                    }
                }
            });
        let dispatcher = match dispatcher {
            Ok(h) => h,
            Err(e) => return Some(self.fail(epoch, format!("spawn dispatcher: {e}"))),
        };

        let src_for_thread = Arc::clone(&source);
        let tx_for_source = tx.clone();
        let health_for_source = Arc::clone(&self.health);
        let (decided_tx, decided_rx) = mpsc::channel::<()>();
        let ready = ReadySignal {
            tx: ready_tx,
            decided: decided_rx,
        };
        let source_thread = match std::thread::Builder::new()
            .name("keytrigger-source".into())
            .spawn(move || {
                src_for_thread.run(tx_for_source.clone(), ready, consume_for_source);
                if health_for_source.lock().source_exited(epoch) {
                    log::warn!("keytrigger: event source exited without a stop request");
                    let _ = tx_for_source.send(Msg::Control(Control::SourceExited));
                }
            }) {
            Ok(h) => h,
            Err(e) => {
                // Unwind the dispatcher we already spawned.
                let _ = tx.send(Msg::Control(Control::Stop));
                self.join_bounded(dispatcher, "dispatcher");
                return Some(self.fail(epoch, format!("spawn source: {e}")));
            }
        };

        // Bounded wait for the backend to come up (Windows queue handshake / tap
        // creation). A timeout, disconnect, or explicit failure aborts start and
        // tears down the threads we already spawned.
        let failure = match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) if self.health.lock().ready(epoch) => None,
            Ok(Ok(())) => Some("event source exited during start".to_string()),
            Ok(Err(e)) => Some(e),
            Err(_) => Some("backend did not become ready".to_string()),
        };
        drop(decided_tx);
        let inner = Inner {
            tx,
            source,
            dispatcher,
            source_thread,
        };
        if let Some(reason) = failure {
            self.shut_down(inner);
            return Some(self.fail(epoch, reason));
        }
        let mut guard = self.inner.lock();
        // Bindings set while starting reached `pending` but no dispatcher.
        let latest = self.pending.lock().clone();
        if latest != initial_bindings {
            let next_consume = ConsumeSet::from_bindings(&latest);
            let shrunk = self.consume.load().intersect(&next_consume);
            publish_consume(&self.consume, &self.held, shrunk);
            let _ = inner.tx.send(Msg::Control(Control::SetBindings(latest)));
        }
        *guard = Some(inner);
        Some(StartOutcome {
            epoch,
            result: Ok(()),
        })
    }

    fn closed_outcome(&self) -> StartOutcome {
        StartOutcome {
            epoch: self.health.lock().epoch,
            result: Err(EngineError::Backend("the app is exiting".to_string())),
        }
    }

    fn zombies_alive(&self) -> bool {
        let mut zombies = self.zombies.lock();
        zombies.retain(|handle| !handle.is_finished());
        !zombies.is_empty()
    }

    /// Join a thread, giving up after JOIN_TIMEOUT: it is then kept in
    /// `zombies`, which blocks new starts until it ends. Returns whether
    /// it finished.
    fn join_bounded(&self, handle: JoinHandle<()>, what: &str) -> bool {
        let deadline = Instant::now() + JOIN_TIMEOUT;
        while !handle.is_finished() {
            if Instant::now() >= deadline {
                log::warn!("keytrigger: {what} thread did not stop in time");
                self.zombies.lock().push(handle);
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = handle.join();
        true
    }

    fn fail(&self, epoch: u64, reason: String) -> StartOutcome {
        self.health.lock().failed(epoch, reason.clone());
        StartOutcome {
            epoch,
            result: Err(EngineError::Backend(reason)),
        }
    }

    /// Stop the dispatcher (reset + synthetic releases) and the source, and
    /// wait a bounded time for each.
    fn shut_down(&self, inner: Inner) {
        let _ = inner.tx.send(Msg::Control(Control::Stop));
        inner.source.request_stop();
        let dispatcher = self.join_bounded(inner.dispatcher, "dispatcher");
        let source = self.join_bounded(inner.source_thread, "event source");
        if !(dispatcher && source) {
            let mut cell = self.health.lock();
            let epoch = cell.epoch;
            cell.failed(epoch, "engine thread did not stop".to_string());
        }
    }

    /// Stop the engine: reset the matcher (synth-release), stop the backend, and
    /// join both threads (bounded). Idempotent.
    pub fn stop(&self) {
        let _lifecycle = self.lifecycle.lock();
        let inner = {
            let mut guard = self.inner.lock();
            // Before the source is asked to stop, so its exit is not reported
            // as unexpected and a pending restart is no longer admitted.
            self.health.lock().stopped();
            guard.take()
        };
        if let Some(inner) = inner {
            self.shut_down(inner);
        }
    }
}

/// The latest requested hold, and the queue of the dispatcher that applies it.
#[derive(Default)]
struct HoldState {
    requested: bool,
    tx: Option<Sender<Msg>>,
}

/// Publish a consume set unless a hold is requested. Publishers and
/// [`TriggerEngine::set_held`] serialize on the hold's lock, so a set published
/// here is never visible after a newer hold has cleared it. The OS hook only
/// loads the set and never takes this lock.
fn publish_consume(consume: &ArcSwap<ConsumeSet>, held: &Mutex<HoldState>, set: ConsumeSet) {
    let held = held.lock();
    if !held.requested {
        consume.store(Arc::new(set));
    }
}

/// Whether a matched event reaches the caller under the current hold. A press
/// made while held is taken, and so is its release, whenever the hold ends.
fn passes_hold(held: bool, taken: &mut HashSet<TriggerId>, te: &TriggerEvent) -> bool {
    match te.phase {
        KeyPhase::Pressed if held => {
            taken.insert(te.id.clone());
            false
        }
        KeyPhase::Pressed => true,
        KeyPhase::Released | KeyPhase::Cancelled => !taken.remove(&te.id),
    }
}

#[cfg(test)]
impl TriggerEngine {
    fn start_for_test(
        &self,
        source: Arc<dyn KeyEventSource>,
        on_event: impl Fn(TriggerEvent) + Send + 'static,
        callbacks: EngineCallbacks,
    ) -> StartOutcome {
        let _lifecycle = self.lifecycle.lock();
        self.start_locked(&mut || true, source, on_event, callbacks)
            .expect("admitted")
    }

    fn start_locked_for_test(
        &self,
        source: Arc<dyn KeyEventSource>,
        callbacks: EngineCallbacks,
    ) -> StartOutcome {
        let _lifecycle = self.lifecycle.lock();
        self.start_locked(&mut || true, source, |_| {}, callbacks)
            .expect("admitted")
    }
}

impl Drop for TriggerEngine {
    fn drop(&mut self) {
        if self.inner.get_mut().is_some() {
            self.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{KeyPhase, KeySpec, Modifier, NamedKey, Side};

    fn raw(key: NamedKey, side: Option<Side>, down: bool) -> Msg {
        Msg::Raw(RawKeyEvent {
            key: KeySpec::Named(key),
            side,
            down,
            is_repeat: false,
        })
    }

    #[test]
    fn engine_mock_hold_end_to_end() {
        let engine = TriggerEngine::new();
        engine.set_bindings(vec![(
            "hold".into(),
            Trigger::ModifierHold {
                modifier: Modifier::Alt,
                side: Side::Right,
            },
        )]);

        let (sink, events) = mpsc::channel();

        let script = vec![
            (
                raw(NamedKey::AltRight, Some(Side::Right), true),
                Duration::from_millis(0),
            ),
            (
                raw(NamedKey::AltRight, Some(Side::Right), false),
                Duration::from_millis(10),
            ),
        ];
        let source: Arc<dyn KeyEventSource> = Arc::new(MockSource::new(script));

        engine
            .start_with_source(source, move |te| {
                let _ = sink.send(te);
            })
            .expect("start");

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut got = Vec::new();
        while got.len() < 2 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match events.recv_timeout(remaining) {
                Ok(te) => got.push(te),
                Err(_) => break,
            }
        }
        engine.stop();
        got.extend(events.try_iter());

        assert_eq!(
            got,
            vec![
                TriggerEvent {
                    id: "hold".into(),
                    phase: KeyPhase::Pressed,
                },
                TriggerEvent {
                    id: "hold".into(),
                    phase: KeyPhase::Released,
                },
            ]
        );
        assert!(!engine.is_running());
    }

    fn meta_j(id: &str) -> Vec<(TriggerId, Trigger)> {
        vec![(
            id.to_string(),
            Trigger::ComboExact {
                mods: ModSet::empty().with(Modifier::Meta),
                key: KeySpec::Named(NamedKey::J),
            },
        )]
    }

    fn consumes_meta_j(engine: &TriggerEngine) -> bool {
        engine.consumes(
            KeySpec::Named(NamedKey::J),
            ModSet::empty().with(Modifier::Meta),
        )
    }

    /// A source the test steps through: it reports when the engine runs it,
    /// can hold its readiness until the test opens it, and sends only what the
    /// test feeds it. Nothing in a stepped test waits on time.
    struct SteppedSource {
        entered: Mutex<Option<mpsc::Sender<()>>>,
        gate: Mutex<Option<mpsc::Receiver<()>>>,
        feed: Mutex<Option<mpsc::Receiver<Msg>>>,
        stop: AtomicBool,
    }

    impl KeyEventSource for SteppedSource {
        fn run(&self, tx: Sender<Msg>, ready: ReadySignal, _c: Arc<ArcSwap<ConsumeSet>>) {
            if let Some(entered) = self.entered.lock().take() {
                let _ = entered.send(());
            }
            if let Some(gate) = self.gate.lock().take() {
                let _ = gate.recv();
            }
            ready.ok();
            let feed = self.feed.lock().take().expect("fed once");
            while !self.stop.load(Ordering::SeqCst) {
                match feed.recv_timeout(Duration::from_millis(5)) {
                    Ok(msg) => {
                        if tx.send(msg).is_err() {
                            return;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                }
            }
        }
        fn request_stop(&self) {
            self.stop.store(true, Ordering::SeqCst);
        }
    }

    /// The test's end of a stepped source.
    struct Stepped {
        feed: mpsc::Sender<Msg>,
        events: Arc<Mutex<Vec<TriggerEvent>>>,
        entered: mpsc::Receiver<()>,
        gate: mpsc::Sender<()>,
    }

    impl Stepped {
        /// Feeds `msgs` and then a fence, and returns every event emitted so
        /// far once the dispatcher has handled them all: the channel keeps
        /// their order, and the fence changes no state.
        fn play(&self, msgs: impl IntoIterator<Item = Msg>) -> Vec<KeyPhase> {
            for msg in msgs {
                self.feed.send(msg).expect("source running");
            }
            let (ack, acked) = mpsc::channel();
            self.feed
                .send(Msg::Control(Control::Fence(ack)))
                .expect("source running");
            acked
                .recv_timeout(Duration::from_secs(30))
                .expect("dispatcher reached the fence");
            self.events.lock().iter().map(|te| te.phase).collect()
        }
    }

    type SteppedStart = (
        Arc<dyn KeyEventSource>,
        Box<dyn Fn(TriggerEvent) + Send>,
        EngineCallbacks,
    );

    /// A stepped source and the callbacks that record into it. With `gated`,
    /// its readiness waits for `Stepped::gate`.
    fn stepped(gated: bool) -> (Stepped, SteppedStart) {
        let (feed, feed_rx) = mpsc::channel();
        let (entered_tx, entered) = mpsc::channel();
        let (gate, gate_rx) = mpsc::channel();
        let source = Arc::new(SteppedSource {
            entered: Mutex::new(Some(entered_tx)),
            gate: Mutex::new(gated.then_some(gate_rx)),
            feed: Mutex::new(Some(feed_rx)),
            stop: AtomicBool::new(false),
        });
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&events);
        let callbacks = EngineCallbacks::default();
        let stepped = Stepped {
            feed,
            events,
            entered,
            gate,
        };
        let on_event: Box<dyn Fn(TriggerEvent) + Send> =
            Box::new(move |te: TriggerEvent| sink.lock().push(te));
        (stepped, (source, on_event, callbacks))
    }

    fn start_stepped(engine: &TriggerEngine) -> Stepped {
        let (stepped, (source, on_event, callbacks)) = stepped(false);
        engine
            .start_for_test(source, on_event, callbacks)
            .result
            .expect("start");
        stepped
    }

    /// Starts `engine` on a gated source and runs `while_starting` once the
    /// start has taken the dispatcher's first hold and spawned the source, but
    /// before the source is ready.
    fn start_stepped_gated(
        engine: &Arc<TriggerEngine>,
        while_starting: impl FnOnce(&TriggerEngine),
    ) -> Stepped {
        let (stepped, (source, on_event, callbacks)) = stepped(true);
        let starting = Arc::clone(engine);
        let start =
            std::thread::spawn(move || starting.start_for_test(source, on_event, callbacks).result);
        stepped.entered.recv().expect("source entered");
        while_starting(engine);
        stepped.gate.send(()).expect("open gate");
        start.join().expect("start thread").expect("start");
        stepped
    }

    fn meta_j_press() -> Vec<Msg> {
        vec![
            raw(NamedKey::MetaLeft, Some(Side::Left), true),
            raw(NamedKey::J, None, true),
            raw(NamedKey::J, None, false),
            raw(NamedKey::MetaLeft, Some(Side::Left), false),
        ]
    }

    /// When told to, presses right Alt and returns as a dead hook or pump would.
    struct PressThenExit {
        go: Mutex<Option<mpsc::Receiver<()>>>,
    }

    impl KeyEventSource for PressThenExit {
        fn run(&self, tx: Sender<Msg>, ready: ReadySignal, _c: Arc<ArcSwap<ConsumeSet>>) {
            ready.ok();
            if let Some(go) = self.go.lock().take() {
                let _ = go.recv();
            }
            let _ = tx.send(raw(NamedKey::AltRight, Some(Side::Right), true));
        }
        fn request_stop(&self) {}
    }

    /// When told to, sends its last message and returns from `run`, as a
    /// backend ending itself does.
    struct EndsWith {
        go: Mutex<Option<mpsc::Receiver<()>>>,
        last: Mutex<Option<Msg>>,
    }

    impl KeyEventSource for EndsWith {
        fn run(&self, tx: Sender<Msg>, ready: ReadySignal, _c: Arc<ArcSwap<ConsumeSet>>) {
            ready.ok();
            if let Some(go) = self.go.lock().take() {
                let _ = go.recv();
            }
            if let Some(msg) = self.last.lock().take() {
                let _ = tx.send(msg);
            }
        }
        fn request_stop(&self) {}
    }

    fn exit_reason(last: Option<Msg>) -> SourceExit {
        let engine = TriggerEngine::new();
        let (tx, rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel();
        engine
            .start_locked_for_test(
                Arc::new(EndsWith {
                    go: Mutex::new(Some(go_rx)),
                    last: Mutex::new(last),
                }),
                EngineCallbacks {
                    on_source_exited: Box::new(move |_, exit| {
                        let _ = tx.send(exit);
                    }),
                    ..EngineCallbacks::default()
                },
            )
            .result
            .expect("start");
        go_tx.send(()).expect("end the source");
        let exit = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("exit reported");
        engine.stop();
        exit
    }

    #[test]
    fn a_reinstall_right_after_ready_is_an_exit_of_a_running_engine() {
        let engine = TriggerEngine::new();
        let (tx, rx) = mpsc::channel();
        engine
            .start_locked_for_test(
                Arc::new(EndsWith {
                    go: Mutex::new(None),
                    last: Mutex::new(Some(Msg::Control(Control::Reinstall))),
                }),
                EngineCallbacks {
                    on_source_exited: Box::new(move |_, exit| {
                        let _ = tx.send(exit);
                    }),
                    ..EngineCallbacks::default()
                },
            )
            .result
            .expect("the start holds even though the source ends at once");
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2))
                .expect("exit reported"),
            SourceExit::Reinstall
        );
        engine.stop();
    }

    #[test]
    fn a_source_that_ends_itself_to_be_reinstalled_says_so() {
        assert_eq!(
            exit_reason(Some(Msg::Control(Control::Reinstall))),
            SourceExit::Reinstall
        );
        assert_eq!(exit_reason(None), SourceExit::Unexpected);
    }

    #[test]
    fn one_missed_modifier_up_ends_only_the_combo_before_its_release() {
        let engine = TriggerEngine::new();
        let key = KeySpec::Named(NamedKey::Space);
        engine.set_bindings(vec![
            (
                "combo".into(),
                Trigger::ComboExact {
                    mods: ModSet::empty().with(Modifier::Control),
                    key,
                },
            ),
            (
                "space".into(),
                Trigger::Chord {
                    mods: ModSet::empty(),
                    key,
                },
            ),
        ]);
        let ctrl = || raw(NamedKey::ControlLeft, Some(Side::Left), true);
        let (tx, rx) = mpsc::channel();
        let events = tx.clone();
        let (done, wait) = mpsc::channel();
        let script = vec![
            ctrl(),
            raw(NamedKey::Space, None, true),
            Msg::MissedUp(KeySpec::Named(NamedKey::ControlLeft)),
            ctrl(),
            raw(NamedKey::Space, None, false),
            Msg::Control(Control::Fence(done)),
        ];
        let source = MockSource::new(
            script
                .into_iter()
                .map(|msg| (msg, Duration::ZERO))
                .collect(),
        );
        engine
            .start_for_test(
                Arc::new(source),
                move |event| events.send((event.id, Some(event.phase))).unwrap(),
                EngineCallbacks {
                    on_key_up_lost: Box::new(move |id| tx.send((id.to_owned(), None)).unwrap()),
                    ..EngineCallbacks::default()
                },
            )
            .result
            .unwrap();
        wait.recv_timeout(Duration::from_secs(2)).unwrap();
        engine.stop();
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            vec![
                ("combo".into(), Some(KeyPhase::Pressed)),
                ("space".into(), Some(KeyPhase::Pressed)),
                ("combo".into(), None),
                ("combo".into(), Some(KeyPhase::Released)),
                ("space".into(), Some(KeyPhase::Released)),
            ]
        );
    }

    #[test]
    fn a_gap_in_the_event_stream_reports_lost_key_ups_before_releasing() {
        let engine = TriggerEngine::new();
        engine.set_bindings(vec![(
            "hold".into(),
            Trigger::ModifierHold {
                modifier: Modifier::Alt,
                side: Side::Right,
            },
        )]);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (done_tx, done_rx) = mpsc::channel();
        let on_event = {
            let seen = Arc::clone(&seen);
            move |event: TriggerEvent| {
                seen.lock().push(format!("{:?}", event.phase));
                if event.phase == KeyPhase::Released {
                    let _ = done_tx.send(());
                }
            }
        };
        let lost = Arc::clone(&seen);
        let outcome = {
            let _lifecycle = engine.lifecycle.lock();
            engine
                .start_locked(
                    &mut || true,
                    Arc::new(MockSource::new(vec![
                        (
                            raw(NamedKey::AltRight, Some(Side::Right), true),
                            Duration::ZERO,
                        ),
                        (Msg::Control(Control::ReEnable), Duration::ZERO),
                    ])),
                    on_event,
                    EngineCallbacks {
                        on_key_ups_lost: Box::new(move || lost.lock().push("lost".into())),
                        ..EngineCallbacks::default()
                    },
                )
                .expect("admitted")
        };
        outcome.result.expect("start");
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("released after the gap");
        let seen = seen.lock().clone();
        engine.stop();
        assert_eq!(seen, vec!["Pressed", "lost", "Released"]);
    }

    #[test]
    fn lost_key_ups_are_reported_before_held_triggers_are_released() {
        let engine = TriggerEngine::new();
        engine.set_bindings(vec![(
            "hold".into(),
            Trigger::ModifierHold {
                modifier: Modifier::Alt,
                side: Side::Right,
            },
        )]);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (go_tx, go_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let on_event = {
            let seen = Arc::clone(&seen);
            move |event: TriggerEvent| {
                seen.lock().push(format!("{:?}", event.phase));
                if event.phase == KeyPhase::Released {
                    let _ = done_tx.send(());
                }
            }
        };
        let exited = Arc::clone(&seen);
        let outcome = {
            let _lifecycle = engine.lifecycle.lock();
            engine
                .start_locked(
                    &mut || true,
                    Arc::new(PressThenExit {
                        go: Mutex::new(Some(go_rx)),
                    }),
                    on_event,
                    EngineCallbacks {
                        on_key_ups_lost: Box::new(move || exited.lock().push("lost".into())),
                        ..EngineCallbacks::default()
                    },
                )
                .expect("admitted")
        };
        outcome.result.expect("start");
        go_tx.send(()).expect("press and exit");
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("released after the exit");
        let before_stop = seen.lock().clone();
        engine.stop();
        assert_eq!(before_stop, vec!["Pressed", "lost", "Released"]);
        assert_eq!(
            seen.lock().last().map(String::as_str),
            Some("lost"),
            "stopping loses key-ups too"
        );
    }

    #[test]
    fn held_engine_takes_new_presses_and_keeps_earlier_releases() {
        let engine = TriggerEngine::new();
        engine.set_bindings(vec![(
            "hold".into(),
            Trigger::ModifierHold {
                modifier: Modifier::Alt,
                side: Side::Right,
            },
        )]);
        let stepped = start_stepped(&engine);
        let alt = |down| raw(NamedKey::AltRight, Some(Side::Right), down);
        let phases = stepped.play([
            alt(true),
            Msg::Control(Control::Hold(true)),
            alt(false),
            alt(true),
            Msg::Control(Control::Hold(false)),
            alt(false),
            alt(true),
            alt(false),
        ]);
        engine.stop();
        assert_eq!(
            phases,
            vec![
                KeyPhase::Pressed,
                KeyPhase::Released,
                KeyPhase::Pressed,
                KeyPhase::Released,
            ]
        );
    }

    #[test]
    fn holding_passes_every_key_through_until_released() {
        let engine = TriggerEngine::new();
        engine.set_bindings(meta_j("first"));
        let stepped = start_stepped(&engine);
        stepped.play([]);
        assert!(consumes_meta_j(&engine));

        engine.set_held(true);
        assert!(!consumes_meta_j(&engine));
        engine.set_bindings(meta_j("second"));
        stepped.play([]);
        assert!(!consumes_meta_j(&engine));

        engine.set_held(false);
        stepped.play([]);
        assert!(consumes_meta_j(&engine));
        engine.stop();
    }

    #[test]
    fn hold_requested_while_stopped_applies_on_start() {
        let engine = TriggerEngine::new();
        engine.set_bindings(meta_j("combo"));
        engine.set_held(true);
        let stepped = start_stepped(&engine);
        assert!(stepped.play(meta_j_press()).is_empty());
        assert!(!consumes_meta_j(&engine));
        engine.stop();
    }

    #[test]
    fn a_hold_outlives_a_source_exit_and_restart() {
        let engine = TriggerEngine::new();
        engine.set_bindings(meta_j("combo"));
        let (epoch, exit, report) = start_exiting(&engine);
        engine.set_held(true);
        exit_and_wait(&exit, &report);
        let (stepped, (source, on_event, callbacks)) = stepped(false);
        let RestartOutcome::Admitted(outcome) =
            engine.restart_with_source(epoch, || true, source, on_event, callbacks)
        else {
            panic!("restart admitted");
        };
        outcome.result.expect("restarted");
        stepped.play([]);
        assert!(!consumes_meta_j(&engine));
        engine.set_held(false);
        stepped.play([]);
        assert!(consumes_meta_j(&engine));
        engine.stop();
    }

    #[test]
    fn a_hold_acquired_while_the_engine_starts_takes_effect() {
        let engine = Arc::new(TriggerEngine::new());
        engine.set_bindings(meta_j("combo"));
        let stepped = start_stepped_gated(&engine, |engine| engine.set_held(true));
        assert!(stepped.play(meta_j_press()).is_empty());
        assert!(!consumes_meta_j(&engine));
        engine.stop();
    }

    #[test]
    fn a_hold_released_while_the_engine_starts_gives_shortcuts_back() {
        let engine = Arc::new(TriggerEngine::new());
        engine.set_bindings(meta_j("combo"));
        engine.set_held(true);
        let stepped = start_stepped_gated(&engine, |engine| engine.set_held(false));
        assert_eq!(
            stepped.play(meta_j_press()),
            vec![KeyPhase::Pressed, KeyPhase::Released]
        );
        assert!(consumes_meta_j(&engine));
        engine.stop();
    }

    #[test]
    fn a_tap_begun_while_held_does_not_fire_after_the_hold_ends() {
        let engine = TriggerEngine::new();
        engine.set_bindings(vec![(
            "tap".into(),
            Trigger::IsolatedTap {
                key: crate::types::TapKey::Mod(Modifier::Control, Side::Left),
                within: Duration::from_secs(60),
            },
        )]);
        let stepped = start_stepped(&engine);
        let control = |down| raw(NamedKey::ControlLeft, Some(Side::Left), down);
        let phases = stepped.play([
            Msg::Control(Control::Hold(true)),
            control(true),
            Msg::Control(Control::Hold(false)),
            control(false),
            control(true),
            control(false),
        ]);
        engine.stop();
        assert_eq!(phases, vec![KeyPhase::Pressed, KeyPhase::Released]);
    }

    fn fallback(phase: KeyPhase) -> Msg {
        Msg::Fallback(
            TriggerEvent {
                id: "primary".into(),
                phase,
            },
            1,
        )
    }

    #[test]
    fn a_fallback_hold_made_before_capture_lasts_until_its_real_release() {
        let engine = TriggerEngine::new();
        let stepped = start_stepped(&engine);
        let held_through_capture = stepped.play([
            Msg::Control(Control::SecureInput(true)),
            fallback(KeyPhase::Pressed),
            Msg::Control(Control::Hold(true)),
        ]);
        assert_eq!(held_through_capture, vec![KeyPhase::Pressed]);
        let released = stepped.play([fallback(KeyPhase::Released)]);
        assert_eq!(released, vec![KeyPhase::Pressed, KeyPhase::Released]);
        engine.stop();
    }

    #[test]
    fn a_fallback_press_during_capture_does_not_block_the_next_one() {
        let engine = TriggerEngine::new();
        let stepped = start_stepped(&engine);
        let phases = stepped.play([
            Msg::Control(Control::SecureInput(true)),
            Msg::Control(Control::Hold(true)),
            fallback(KeyPhase::Pressed),
            Msg::Control(Control::Hold(false)),
            fallback(KeyPhase::Pressed),
            fallback(KeyPhase::Released),
        ]);
        engine.stop();
        assert_eq!(phases, vec![KeyPhase::Pressed, KeyPhase::Released]);
    }

    #[test]
    fn concurrent_start_installs_only_one_event_source() {
        let engine = Arc::new(TriggerEngine::new());
        let barrier = Arc::new(std::sync::Barrier::new(3));

        let start = |engine: Arc<TriggerEngine>, barrier: Arc<std::sync::Barrier>| {
            std::thread::spawn(move || {
                barrier.wait();
                engine.start_with_source(Arc::new(MockSource::new(Vec::new())), |_| {})
            })
        };

        let first = start(Arc::clone(&engine), Arc::clone(&barrier));
        let second = start(Arc::clone(&engine), Arc::clone(&barrier));
        barrier.wait();

        let outcomes = [
            first.join().expect("first starter"),
            second.join().expect("second starter"),
        ];
        assert_eq!(outcomes.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(
            outcomes
                .iter()
                .filter(|result| matches!(result, Err(EngineError::AlreadyRunning)))
                .count(),
            1
        );

        engine.stop();
        assert!(!engine.is_running());
    }

    /// Signals ready, then returns from `run` when told to (a dead hook pump).
    struct ExitingSource {
        exit: Mutex<Option<mpsc::Receiver<()>>>,
    }

    impl KeyEventSource for ExitingSource {
        fn run(&self, _tx: Sender<Msg>, ready: ReadySignal, _c: Arc<ArcSwap<ConsumeSet>>) {
            ready.ok();
            if let Some(exit) = self.exit.lock().take() {
                let _ = exit.recv();
            }
        }
        fn request_stop(&self) {}
    }

    /// Start an engine whose source exits on command; returns the trigger to
    /// make it exit and a receiver for the exit report (its epoch).
    fn start_exiting(engine: &TriggerEngine) -> (u64, mpsc::Sender<()>, mpsc::Receiver<u64>) {
        let (exit_tx, exit_rx) = mpsc::channel();
        let (report_tx, report_rx) = mpsc::channel();
        let outcome = engine.start_locked_for_test(
            Arc::new(ExitingSource {
                exit: Mutex::new(Some(exit_rx)),
            }),
            EngineCallbacks {
                on_source_exited: Box::new(move |epoch, _| {
                    let _ = report_tx.send(epoch);
                }),
                ..EngineCallbacks::default()
            },
        );
        outcome.result.expect("start");
        (outcome.epoch, exit_tx, report_rx)
    }

    fn quiet() -> Arc<dyn KeyEventSource> {
        Arc::new(MockSource::new(Vec::new()))
    }

    fn exit_and_wait(exit: &mpsc::Sender<()>, report: &mpsc::Receiver<u64>) -> u64 {
        exit.send(()).expect("exit source");
        report
            .recv_timeout(Duration::from_secs(2))
            .expect("exit reported")
    }

    #[test]
    fn pump_exit_is_reported_with_its_epoch_and_start_works_again() {
        let engine = TriggerEngine::new();
        let (epoch, exit, report) = start_exiting(&engine);
        assert_eq!(engine.health(), EngineHealth::Running);
        assert_eq!(engine.running_epoch(), Some(epoch));
        assert_eq!(exit_and_wait(&exit, &report), epoch);
        assert_eq!(engine.running_epoch(), None);
        assert_eq!(engine.health(), EngineHealth::Exited);
        assert!(!engine.is_running());
        engine
            .start_with_source(quiet(), |_| {})
            .expect("start after exit");
        assert!(engine.running_epoch().is_some_and(|new| new != epoch));
        assert!(engine.is_running());
        engine.stop();
    }

    #[test]
    fn restart_after_exit_is_admitted_once() {
        let engine = TriggerEngine::new();
        let (epoch, exit, report) = start_exiting(&engine);
        exit_and_wait(&exit, &report);
        let RestartOutcome::Admitted(outcome) =
            engine.restart_with_source(epoch, || true, quiet(), |_| {}, EngineCallbacks::default())
        else {
            panic!("first restart must be admitted");
        };
        assert!(outcome.result.is_ok());
        assert!(outcome.epoch > epoch);
        assert!(engine.is_running());
        // The same exit cannot be restarted twice.
        assert!(matches!(
            engine.restart_with_source(epoch, || true, quiet(), |_| {}, EngineCallbacks::default()),
            RestartOutcome::NotAdmitted
        ));
        engine.stop();
    }

    #[test]
    fn a_stop_after_the_exit_cancels_the_restart() {
        let engine = TriggerEngine::new();
        let (epoch, exit, report) = start_exiting(&engine);
        exit_and_wait(&exit, &report);
        engine.stop();
        assert!(matches!(
            engine.restart_with_source(epoch, || true, quiet(), |_| {}, EngineCallbacks::default()),
            RestartOutcome::NotAdmitted
        ));
        assert_eq!(engine.health(), EngineHealth::Stopped);
    }

    #[test]
    fn a_manual_start_after_the_exit_cancels_the_restart() {
        let engine = TriggerEngine::new();
        let (epoch, exit, report) = start_exiting(&engine);
        exit_and_wait(&exit, &report);
        engine
            .start_with_source(quiet(), |_| {})
            .expect("manual start");
        assert!(matches!(
            engine.restart_with_source(epoch, || true, quiet(), |_| {}, EngineCallbacks::default()),
            RestartOutcome::NotAdmitted
        ));
        engine.stop();
    }

    #[test]
    fn app_exit_cancels_the_restart() {
        let engine = TriggerEngine::new();
        let (epoch, exit, report) = start_exiting(&engine);
        exit_and_wait(&exit, &report);
        engine.close_for_exit();
        assert!(matches!(
            engine.restart_with_source(epoch, || true, quiet(), |_| {}, EngineCallbacks::default()),
            RestartOutcome::NotAdmitted
        ));
        assert!(!engine.is_running());
    }

    #[test]
    fn a_stop_racing_the_restart_leaves_one_outcome() {
        // Barrier: the stop and the restart contend for the lifecycle lock.
        let engine = Arc::new(TriggerEngine::new());
        let (epoch, exit, report) = start_exiting(&engine);
        exit_and_wait(&exit, &report);
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let stopper = {
            let (engine, barrier) = (Arc::clone(&engine), Arc::clone(&barrier));
            std::thread::spawn(move || {
                barrier.wait();
                engine.stop();
            })
        };
        barrier.wait();
        let restarted = matches!(
            engine.restart_with_source(epoch, || true, quiet(), |_| {}, EngineCallbacks::default()),
            RestartOutcome::Admitted(_)
        );
        stopper.join().expect("stopper");
        // Either the stop came first (restart refused) or second (it stopped
        // the restarted engine): never a running engine after both.
        let _ = restarted;
        assert!(!engine.is_running());
        engine.stop();
    }

    #[test]
    fn failed_start_reports_failed_with_its_epoch_and_can_retry() {
        struct Refuses;
        impl KeyEventSource for Refuses {
            fn run(&self, _tx: Sender<Msg>, ready: ReadySignal, _c: Arc<ArcSwap<ConsumeSet>>) {
                ready.err("hook install refused");
            }
            fn request_stop(&self) {}
        }
        let engine = TriggerEngine::new();
        let outcome = engine.start_locked_for_test(Arc::new(Refuses), EngineCallbacks::default());
        assert!(matches!(outcome.result, Err(EngineError::Backend(_))));
        assert_eq!(
            engine.health(),
            EngineHealth::Failed("hook install refused".into())
        );
        let retry = engine.start_locked_for_test(quiet(), EngineCallbacks::default());
        assert!(retry.result.is_ok() && retry.epoch > outcome.epoch);
        engine.stop();
    }

    #[test]
    fn a_source_that_never_stops_does_not_hang_stop() {
        struct Stuck;
        impl KeyEventSource for Stuck {
            fn run(&self, _tx: Sender<Msg>, ready: ReadySignal, _c: Arc<ArcSwap<ConsumeSet>>) {
                ready.ok();
                std::thread::sleep(Duration::from_secs(4));
            }
            fn request_stop(&self) {}
        }
        let engine = TriggerEngine::new();
        engine
            .start_with_source(Arc::new(Stuck), |_| {})
            .expect("start");
        let begun = Instant::now();
        engine.stop();
        assert!(begun.elapsed() < Duration::from_secs(3));
        assert!(matches!(engine.health(), EngineHealth::Failed(_)));
        // The stuck source could still swallow keys: no new engine meanwhile.
        assert!(engine.start_with_source(quiet(), |_| {}).is_err());
    }

    #[test]
    fn a_refused_restart_budget_leaves_the_engine_exited() {
        let engine = TriggerEngine::new();
        let (epoch, exit, report) = start_exiting(&engine);
        exit_and_wait(&exit, &report);
        assert!(matches!(
            engine.restart_with_source(
                epoch,
                || false,
                quiet(),
                |_| {},
                EngineCallbacks::default()
            ),
            RestartOutcome::NotAdmitted
        ));
        assert_eq!(engine.health(), EngineHealth::Exited);
    }

    #[test]
    fn the_budget_is_charged_before_a_replacement_can_report_its_exit() {
        struct ExitsSoon;
        impl KeyEventSource for ExitsSoon {
            fn run(&self, _tx: Sender<Msg>, ready: ReadySignal, _c: Arc<ArcSwap<ConsumeSet>>) {
                ready.ok();
                std::thread::sleep(Duration::from_millis(50));
            }
            fn request_stop(&self) {}
        }
        let engine = TriggerEngine::new();
        let (epoch, exit, report) = start_exiting(&engine);
        exit_and_wait(&exit, &report);
        let charged = Arc::new(AtomicBool::new(false));
        let (seen_tx, seen_rx) = mpsc::channel();
        let charged_at_exit = Arc::clone(&charged);
        let outcome = engine.restart_with_source(
            epoch,
            || {
                charged.store(true, Ordering::SeqCst);
                true
            },
            Arc::new(ExitsSoon),
            |_| {},
            EngineCallbacks {
                on_source_exited: Box::new(move |_, _| {
                    let _ = seen_tx.send(charged_at_exit.load(Ordering::SeqCst));
                }),
                ..EngineCallbacks::default()
            },
        );
        assert!(matches!(outcome, RestartOutcome::Admitted(_)));
        assert!(seen_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("replacement exit reported"));
        engine.stop();
    }

    fn j() -> KeySpec {
        KeySpec::Named(NamedKey::J)
    }

    #[test]
    fn consume_set_intersect_keeps_only_shared_specs() {
        let meta_j = ModSet::empty().with(Modifier::Meta);
        let current = ConsumeSet::from_bindings(&[
            (
                "survives".into(),
                Trigger::ComboExact {
                    mods: meta_j,
                    key: j(),
                },
            ),
            (
                "removed".into(),
                Trigger::SingleKey {
                    key: KeySpec::Named(NamedKey::Escape),
                },
            ),
        ]);
        let next = ConsumeSet::from_bindings(&[
            (
                "survives-renamed".into(),
                Trigger::ComboExact {
                    mods: meta_j,
                    key: j(),
                },
            ),
            (
                "added".into(),
                Trigger::SingleKey {
                    key: KeySpec::Named(NamedKey::K),
                },
            ),
        ]);

        let intersect = current.intersect(&next);

        assert_eq!(
            intersect,
            ConsumeSet {
                combos: vec![(meta_j, j())],
                singles: vec![],
            }
        );
        assert!(intersect.consumes(j(), meta_j));
        assert!(!intersect.consumes(KeySpec::Named(NamedKey::Escape), ModSet::empty()));
        assert!(!intersect.consumes(KeySpec::Named(NamedKey::K), ModSet::empty()));
    }
    #[test]
    fn consume_set_exact_combo_consumes() {
        let set = ConsumeSet::from_bindings(&[(
            "ce".into(),
            Trigger::ComboExact {
                mods: ModSet::empty().with(Modifier::Meta).with(Modifier::Shift),
                key: j(),
            },
        )]);
        // exact mods + matching key → consume
        assert!(set.consumes(
            j(),
            ModSet::empty().with(Modifier::Meta).with(Modifier::Shift),
        ));
    }

    #[test]
    fn consume_set_superset_and_subset_combo_do_not_consume() {
        let set = ConsumeSet::from_bindings(&[(
            "ce".into(),
            Trigger::ComboExact {
                mods: ModSet::empty().with(Modifier::Meta),
                key: j(),
            },
        )]);
        // SUPERSET (Cmd+Shift) → must NOT consume (exact match only)
        assert!(!set.consumes(
            j(),
            ModSet::empty().with(Modifier::Meta).with(Modifier::Shift),
        ));
        // subset (no mods) → must NOT consume
        assert!(!set.consumes(j(), ModSet::empty()));
        // wrong key → must NOT consume
        assert!(!set.consumes(
            KeySpec::Named(NamedKey::K),
            ModSet::empty().with(Modifier::Meta),
        ));
    }

    #[test]
    fn consume_set_single_key_consumes_only_with_zero_mods() {
        let set = ConsumeSet::from_bindings(&[(
            "s".into(),
            Trigger::SingleKey {
                key: KeySpec::Named(NamedKey::Escape),
            },
        )]);
        // zero mods → consume
        assert!(set.consumes(KeySpec::Named(NamedKey::Escape), ModSet::empty()));
        // any modifier held → must NOT consume
        assert!(!set.consumes(
            KeySpec::Named(NamedKey::Escape),
            ModSet::empty().with(Modifier::Shift),
        ));
    }

    #[test]
    fn consume_set_empty_never_consumes() {
        let set = ConsumeSet::default();
        assert!(!set.consumes(j(), ModSet::empty()));
        assert!(!set.consumes(j(), ModSet::empty().with(Modifier::Meta)));
    }
    #[test]
    fn consume_set_filters_bare_modifier_single_keys() {
        // Bare-modifier SingleKeys must NOT enter the consume set: consuming a
        // modifier would globally swallow Control/Shift/Alt/Win (Ctrl+C/V etc.).
        let set = ConsumeSet::from_bindings(&[
            (
                "blocked-ctrl".into(),
                Trigger::SingleKey {
                    key: KeySpec::Named(NamedKey::ControlLeft),
                },
            ),
            (
                "blocked-alt".into(),
                Trigger::SingleKey {
                    key: KeySpec::Named(NamedKey::AltLeft),
                },
            ),
            (
                "blocked-shift".into(),
                Trigger::SingleKey {
                    key: KeySpec::Named(NamedKey::ShiftRight),
                },
            ),
            (
                "blocked-meta".into(),
                Trigger::SingleKey {
                    key: KeySpec::Named(NamedKey::MetaLeft),
                },
            ),
            (
                "kept".into(),
                Trigger::SingleKey {
                    key: KeySpec::Named(NamedKey::F8),
                },
            ),
        ]);
        // Only the non-modifier single survives into the set.
        assert_eq!(set.singles, vec![KeySpec::Named(NamedKey::F8)]);
        // The filtered modifier is not consumed even with zero mods held.
        assert!(!set.consumes(KeySpec::Named(NamedKey::ControlLeft), ModSet::empty()));
        // The non-modifier single is consumed as before.
        assert!(set.consumes(KeySpec::Named(NamedKey::F8), ModSet::empty()));
    }
}
