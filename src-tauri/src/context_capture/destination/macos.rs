use crate::writing::{
    terminal_agents::{agent_executable, agent_runtime_executable},
    PolishDestination,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

pub(super) fn probe(
    pid: u64,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Option<PolishDestination> {
    let pid = i32::try_from(pid).ok().filter(|pid| *pid > 0)?;
    if super::super::hint::frontmost_pid() != Some(pid) {
        return None;
    }
    let label = super::super::macos::focused_window_title(pid, 128, deadline, cancelled)?;
    let candidate = crate::writing::terminal_agents::detect_terminal_agent(Some(&label), None)?;
    if super::super::hint::frontmost_pid() != Some(pid) {
        return None;
    }
    candidate.with_live_agent(live_agent(pid, deadline, cancelled))
}

fn live_agent(pid: i32, deadline: Instant, cancelled: &AtomicBool) -> Option<bool> {
    const LIMIT: usize = 128;
    let mut pending = std::collections::VecDeque::from([(pid, 0)]);
    let mut seen = 0;
    let mut complete = true;
    while let Some((parent, depth)) = pending.pop_front() {
        if cancelled.load(Ordering::Acquire) || Instant::now() >= deadline {
            return None;
        }
        let mut children = [0i32; LIMIT];
        // SAFETY: libproc takes a byte capacity and returns a PID count.
        let count = usize::try_from(unsafe {
            libc::proc_listchildpids(
                parent,
                children.as_mut_ptr().cast(),
                size_of_val(&children) as i32,
            )
        })
        .ok()?;
        if count >= LIMIT || (depth == 6 && count != 0) {
            complete = false;
        }
        if depth == 6 {
            continue;
        }
        for &child in children.iter().take(count) {
            if seen == LIMIT || Instant::now() >= deadline || cancelled.load(Ordering::Acquire) {
                return None;
            }
            seen += 1;
            let mut name = [0u8; 256];
            // SAFETY: the name buffer is writable for exactly the supplied size.
            let length =
                unsafe { libc::proc_name(child, name.as_mut_ptr().cast(), name.len() as u32) };
            if length <= 0 {
                complete = false;
            } else if let Ok(proc_name) = std::str::from_utf8(&name[..length as usize]) {
                if agent_executable(proc_name) {
                    return Some(true);
                }
                if agent_runtime_executable(proc_name) {
                    // An interpreter child may host a CLI agent (e.g. node/python);
                    // do not let a missing literal agent binary veto a matching title.
                    complete = false;
                }
            } else {
                complete = false;
            }
            pending.push_back((child, depth + 1));
        }
    }
    complete.then_some(false)
}
