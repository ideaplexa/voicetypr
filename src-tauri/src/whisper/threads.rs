/// Whisper CPU threads: one per physical core when the core count is known, so SMT
/// siblings do not share a core's vector units with ggml's busy-wait barriers (MOI-1322).
/// Hybrid x86 parts count every core, performance and efficiency alike: 6P + 8E with
/// 20 logical processors gives 14. Without a core count it keeps the earlier rule of
/// logical processors minus one, leaving one for the UI.
pub(crate) fn whisper_threads(physical: Option<usize>, logical: usize) -> i32 {
    let threads = match physical {
        Some(cores) if cores > 0 => cores.min(logical.max(1)),
        _ => logical.saturating_sub(1),
    };
    i32::try_from(threads.max(1)).unwrap_or(i32::MAX)
}

/// Physical cores across all processor groups, from
/// `GetLogicalProcessorInformationEx(RelationProcessorCore)`; `None` if Windows cannot say.
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub(crate) fn physical_cores() -> Option<usize> {
    static CORES: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    *CORES.get_or_init(count_physical_cores)
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
pub(crate) fn physical_cores() -> Option<usize> {
    None
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
fn count_physical_cores() -> Option<usize> {
    use windows::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, RelationProcessorCore,
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };

    let mut length = 0u32;
    // SAFETY: without a buffer the call only writes the required length.
    let _ = unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut length) };
    if length == 0 {
        return None;
    }
    let mut buffer = vec![0u64; (length as usize).div_ceil(8)];
    let records = buffer
        .as_mut_ptr()
        .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
    // SAFETY: the buffer holds at least `length` bytes, 8-byte aligned.
    unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, Some(records), &mut length) }
        .ok()?;

    let base = buffer.as_ptr().cast::<u8>();
    let end = (length as usize).min(buffer.len() * 8);
    let header = 2 * std::mem::size_of::<u32>();
    let (mut offset, mut cores) = (0usize, 0usize);
    while offset + header <= end {
        // SAFETY: offset + header <= end, inside the buffer Windows filled; records may be
        // unaligned, so the two header fields are read unaligned through raw pointers.
        let (relationship, size) = unsafe {
            let record = base
                .add(offset)
                .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
            (
                std::ptr::read_unaligned(std::ptr::addr_of!((*record).Relationship)),
                std::ptr::read_unaligned(std::ptr::addr_of!((*record).Size)) as usize,
            )
        };
        if size == 0 {
            return None;
        }
        if relationship == RelationProcessorCore {
            cores += 1;
        }
        offset += size;
    }
    (cores > 0).then_some(cores)
}

#[cfg(test)]
mod tests {
    use super::whisper_threads;

    #[test]
    fn four_cores_eight_threads_uses_four() {
        assert_eq!(whisper_threads(Some(4), 8), 4);
    }

    #[test]
    fn eight_cores_sixteen_threads_uses_eight() {
        assert_eq!(whisper_threads(Some(8), 16), 8);
    }

    #[test]
    fn hybrid_six_performance_eight_efficiency_uses_every_core() {
        assert_eq!(whisper_threads(Some(14), 20), 14);
    }

    #[test]
    fn unknown_core_count_leaves_one_logical_processor_free() {
        assert_eq!(whisper_threads(None, 16), 15);
        assert_eq!(whisper_threads(Some(0), 16), 15);
    }

    #[test]
    fn one_logical_processor_uses_one_thread() {
        assert_eq!(whisper_threads(None, 1), 1);
        assert_eq!(whisper_threads(Some(1), 1), 1);
        assert_eq!(whisper_threads(None, 0), 1);
    }
}
