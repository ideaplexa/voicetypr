use crate::writing::{
    terminal_agents::{agent_executable, agent_runtime_executable, detect_terminal_agent},
    PolishDestination,
};
use std::time::Instant;
use windows::core::{Owned, HRESULT};
use windows::Win32::Foundation::ERROR_NO_MORE_FILES;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

pub(super) fn probe(
    pid: u64,
    title: Option<String>,
    deadline: Instant,
) -> Option<PolishDestination> {
    let candidate = detect_terminal_agent(title.as_deref(), None)?;
    drop(title);
    if candidate == PolishDestination::Shell {
        return Some(candidate);
    }
    let pid = u32::try_from(pid).ok().filter(|pid| *pid != 0)?;
    candidate.with_live_agent(live_agent(pid, deadline))
}

fn live_agent(pid: u32, deadline: Instant) -> Option<bool> {
    // SAFETY: the snapshot transfers a valid handle to Owned. ToolHelp writes
    // one initialized, correctly sized entry per call. Retain no names.
    let snapshot = unsafe { Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut parents = std::collections::HashMap::new();
    let mut agents = Vec::new();
    let mut runtimes = Vec::new();
    unsafe { Process32FirstW(*snapshot, &mut entry).ok()? };
    for _ in 0..4096 {
        if Instant::now() >= deadline {
            return None;
        }
        parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
        let end = entry.szExeFile.iter().position(|&c| c == 0)?;
        if end <= 32 {
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]).to_ascii_lowercase();
            let stem = name.strip_suffix(".exe").unwrap_or(&name);
            if agent_executable(stem) {
                agents.push(entry.th32ParentProcessID);
            } else if agent_runtime_executable(stem) {
                runtimes.push(entry.th32ParentProcessID);
            }
        }
        if let Err(error) = unsafe { Process32NextW(*snapshot, &mut entry) } {
            if error.code() != HRESULT::from_win32(ERROR_NO_MORE_FILES.0) {
                return None;
            }
            let has_descendant = |candidates: &[u32]| -> Option<bool> {
                for &(mut parent) in candidates {
                    for _ in 0..8 {
                        if Instant::now() >= deadline {
                            return None;
                        }
                        if parent == pid {
                            return Some(true);
                        }
                        let Some(&next) = parents.get(&parent) else {
                            break;
                        };
                        if next == 0 || next == parent {
                            break;
                        }
                        parent = next;
                    }
                }
                Some(false)
            };
            if has_descendant(&agents)? {
                return Some(true);
            }
            if has_descendant(&runtimes)? {
                // An interpreter child may host a CLI agent; avoid false veto.
                return None;
            }
            return Some(false);
        }
    }
    None
}
