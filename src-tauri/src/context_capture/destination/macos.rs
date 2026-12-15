use crate::writing::{terminal_agents::agent_executable, PolishDestination};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

pub(super) fn probe(
    pid: u64,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Option<PolishDestination> {
    let pid = i32::try_from(pid).ok().filter(|pid| *pid > 0)?;
    let candidate = super::super::macos::terminal_label(pid, deadline, cancelled)?;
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
            } else if std::str::from_utf8(&name[..length as usize]).is_ok_and(agent_executable) {
                return Some(true);
            }
            pending.push_back((child, depth + 1));
        }
    }
    complete.then_some(false)
}
