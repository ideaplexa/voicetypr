use std::ffi::c_void;

use dispatch2::{
    _dispatch_source_type_memorypressure, dispatch_source_memorypressure_flags_t as Flags,
    DispatchObject, DispatchRetained, DispatchSource,
};
use objc2_foundation::{NSProcessInfo, NSProcessInfoThermalState as State};

use super::{Power, Pressure, Sender, Thermal};

pub(super) fn power() -> Power {
    let info = NSProcessInfo::processInfo();
    Power {
        low: info.isLowPowerModeEnabled(),
        thermal: match info.thermalState() {
            State::Critical => Thermal::Critical,
            State::Serious => Thermal::Serious,
            State::Fair => Thermal::Fair,
            _ => Thermal::Nominal,
        },
    }
}

const NORMAL: usize = Flags::DISPATCH_MEMORYPRESSURE_NORMAL.0 as usize;
const WARN: usize = Flags::DISPATCH_MEMORYPRESSURE_WARN.0 as usize;
const CRITICAL: usize = Flags::DISPATCH_MEMORYPRESSURE_CRITICAL.0 as usize;

pub(super) struct Watcher(DispatchRetained<DispatchSource>);

struct Context {
    source: DispatchRetained<DispatchSource>,
    sender: Sender,
}

extern "C" fn event(raw: *mut c_void) {
    // SAFETY: libdispatch serializes these callbacks and runs cancelled last.
    let context = unsafe { &*raw.cast::<Context>() };
    let flags = context.source.data();
    if flags & NORMAL != 0 {
        let _ = context.sender.send(Pressure::Normal);
    } else if flags & CRITICAL != 0 {
        let _ = context.sender.send(Pressure::Critical);
    } else if flags & WARN != 0 {
        let _ = context.sender.send(Pressure::Warning);
    }
}

extern "C" fn cancelled(raw: *mut c_void) {
    // SAFETY: the unique Box from watch stays alive through any pending event.
    unsafe { drop(Box::from_raw(raw.cast::<Context>())) }
}

pub(super) fn watch(sender: Sender) -> Watcher {
    // SAFETY: the system memory-pressure type takes handle zero and a mask
    // of pressure flags. None selects the default global dispatch queue.
    let source = unsafe {
        DispatchSource::new(
            (&raw const _dispatch_source_type_memorypressure).cast_mut(),
            0,
            NORMAL | WARN | CRITICAL,
            None,
        )
    };
    let context = Box::new(Context {
        source: source.clone(),
        sender,
    });
    // SAFETY: installed before activation and freed only by cancelled.
    unsafe { source.set_context(Box::into_raw(context).cast()) };
    source.set_event_handler_f(event);
    source.set_cancel_handler_f(cancelled);
    source.activate();
    Watcher(source)
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
