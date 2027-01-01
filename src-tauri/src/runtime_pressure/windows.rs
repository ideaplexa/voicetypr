use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0},
    System::{
        Memory::{
            CreateMemoryResourceNotification, HighMemoryResourceNotification,
            LowMemoryResourceNotification,
        },
        Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
        Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE},
    },
};

use super::{Power, Pressure, Sender, Thermal};

pub(super) fn power() -> Power {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: status is writable for the duration of the call.
    let low = unsafe { GetSystemPowerStatus(&mut status) }.is_ok() && status.SystemStatusFlag == 1;
    Power {
        low,
        thermal: Thermal::Nominal,
    }
}

pub(super) struct Watcher {
    stop: Arc<OwnedHandle>,
    thread: Option<JoinHandle<()>>,
}

pub(super) fn watch(sender: Sender) -> Option<Watcher> {
    // SAFETY: each successful call returns a fresh, owned kernel handle.
    let (stop, low, high) = unsafe {
        (
            Arc::new(OwnedHandle::from_raw_handle(
                CreateEventW(None, true, false, None).ok()?.0,
            )),
            OwnedHandle::from_raw_handle(
                CreateMemoryResourceNotification(LowMemoryResourceNotification)
                    .ok()?
                    .0,
            ),
            OwnedHandle::from_raw_handle(
                CreateMemoryResourceNotification(HighMemoryResourceNotification)
                    .ok()?
                    .0,
            ),
        )
    };
    let cancel = stop.clone();
    let thread = thread::Builder::new()
        .name("memory-pressure".into())
        .spawn(move || {
            // Notifications are level-triggered. Wait for recovery before rearming
            // low memory so sustained pressure never turns into a busy loop.
            let mut waiting_low = true;
            loop {
                let resource = if waiting_low { &low } else { &high };
                let handles = [
                    HANDLE(cancel.as_raw_handle()),
                    HANDLE(resource.as_raw_handle()),
                ];
                // SAFETY: both owned handles outlive the wait. Stop wins ties.
                let result = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                if result.0 != WAIT_OBJECT_0.0 + 1 {
                    break;
                }
                if waiting_low && sender.send(Pressure::Critical).is_err() {
                    break;
                }
                waiting_low = !waiting_low;
            }
        })
        .ok()?;
    Some(Watcher {
        stop,
        thread: Some(thread),
    })
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // SAFETY: both this owner and the waiter retain the event.
        unsafe {
            let _ = SetEvent(HANDLE(self.stop.as_raw_handle()));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
