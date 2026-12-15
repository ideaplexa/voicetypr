use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};

static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
static CLIPBOARD_WORK: AtomicUsize = AtomicUsize::new(0);

pub(crate) struct UpdateBlocker {
    clipboard: bool,
}

impl UpdateBlocker {
    pub(crate) fn begin() -> Self {
        IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
        Self { clipboard: false }
    }

    pub(crate) fn begin_clipboard() -> Self {
        let mut work = Self::begin();
        CLIPBOARD_WORK.fetch_add(1, Ordering::SeqCst);
        work.clipboard = true;
        work
    }

    #[cfg(any(target_os = "windows", test))]
    pub(crate) fn drain_clipboard_until(deadline: std::time::Instant) -> bool {
        while CLIPBOARD_WORK.load(Ordering::SeqCst) != 0 {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return false;
            }
            std::thread::sleep(remaining.min(std::time::Duration::from_millis(10)));
        }
        true
    }

    pub(super) fn pending() -> bool {
        IN_FLIGHT.load(Ordering::SeqCst) != 0
    }
}

impl Drop for UpdateBlocker {
    fn drop(&mut self) {
        if self.clipboard {
            CLIPBOARD_WORK.fetch_sub(1, Ordering::SeqCst);
        }
        IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Phase {
    #[default]
    Ready,
    Installing,
    Installed,
    Restarting,
    Exiting,
}

#[derive(Default)]
pub(crate) struct Handoff(Mutex<Phase>);

#[derive(Clone, Copy)]
pub(super) enum Action {
    Install,
    Restart,
}

pub(super) struct Reservation {
    handoff: Arc<Handoff>,
    on_drop: Phase,
}

impl Handoff {
    pub(crate) fn admit_work(&self) -> Result<UpdateBlocker, &'static str> {
        self.admit(UpdateBlocker::begin)
    }

    pub(crate) fn admit_clipboard(&self) -> Result<UpdateBlocker, &'static str> {
        self.admit(UpdateBlocker::begin_clipboard)
    }

    fn admit(&self, begin: fn() -> UpdateBlocker) -> Result<UpdateBlocker, &'static str> {
        let phase = self.0.lock().map_err(|_| "Update state unavailable")?;
        if matches!(*phase, Phase::Ready | Phase::Installed) {
            Ok(begin())
        } else {
            Err("Voicetypr is updating or quitting. Try again after restart.")
        }
    }

    pub(crate) fn close_for_exit(&self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Phase::Exiting;
    }

    pub(crate) fn is_exiting(&self) -> bool {
        self.0.lock().is_ok_and(|phase| *phase == Phase::Exiting)
    }

    pub(crate) fn allows_start(&self) -> bool {
        self.0
            .lock()
            .is_ok_and(|phase| matches!(*phase, Phase::Ready | Phase::Installed))
    }

    pub(super) fn reserve(
        self: &Arc<Self>,
        action: Action,
        idle: impl FnOnce() -> bool,
    ) -> Result<Option<Reservation>, String> {
        let mut phase = self.0.lock().map_err(|_| "Update state unavailable")?;
        let next = match (*phase, action) {
            (Phase::Ready, Action::Install) => Phase::Installing,
            (Phase::Installed, Action::Restart) => Phase::Restarting,
            _ => return Err("Update already in progress or no longer available".into()),
        };
        if !idle() || UpdateBlocker::pending() {
            return Ok(None);
        }
        let on_drop = *phase;
        *phase = next;
        Ok(Some(Reservation {
            handoff: self.clone(),
            on_drop,
        }))
    }
}

impl Reservation {
    fn check_exit(&self) -> Result<(), String> {
        if self
            .handoff
            .0
            .lock()
            .is_ok_and(|phase| *phase != Phase::Exiting)
        {
            Ok(())
        } else {
            Err("Voicetypr is quitting".into())
        }
    }

    pub(super) fn install(
        mut self,
        install: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        self.check_exit()?;
        install()?;
        self.on_drop = Phase::Installed;
        Ok(())
    }

    pub(super) fn restart(mut self, restart: impl FnOnce()) -> Result<(), String> {
        self.check_exit()?;
        restart();
        self.on_drop = Phase::Restarting;
        Ok(())
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut phase = self.handoff.0.lock().unwrap_or_else(|e| e.into_inner());
        if *phase != Phase::Exiting {
            *phase = self.on_drop;
        }
    }
}
