use std::mem::size_of;
use std::ptr::null_mut;
use windows_sys::Win32::System::SystemInformation::{
    CpuSetInformation, GetSystemCpuSetInformation, GROUP_AFFINITY, SYSTEM_CPU_SET_INFORMATION,
    SYSTEM_CPU_SET_INFORMATION_ALLOCATED, SYSTEM_CPU_SET_INFORMATION_ALLOCATED_TO_TARGET_PROCESS,
    SYSTEM_CPU_SET_INFORMATION_PARKED, SYSTEM_CPU_SET_INFORMATION_REALTIME,
};
use windows_sys::Win32::System::Threading::{
    GetActiveProcessorGroupCount, GetCurrentProcess, GetCurrentThread, GetProcessAffinityMask,
    GetProcessDefaultCpuSets, GetThreadGroupAffinity, SetThreadAffinityMask,
};

pub(super) fn physical_masks(count: usize) -> Option<Vec<usize>> {
    let process = unsafe { GetCurrentProcess() };
    let (mut process_mask, mut system_mask) = (0, 0);
    let mut defaults = 0;
    if count < 2
        || unsafe { GetActiveProcessorGroupCount() } != 1
        || unsafe { GetProcessAffinityMask(process, &mut process_mask, &mut system_mask) } == 0
        || unsafe { GetProcessDefaultCpuSets(process, null_mut(), 0, &mut defaults) } == 0
        || defaults != 0
    {
        return None;
    }
    let mut bytes = 0;
    unsafe { GetSystemCpuSetInformation(null_mut(), 0, &mut bytes, process, 0) };
    let capacity = bytes;
    if capacity == 0 || capacity > 64 * 1024 {
        return None;
    }
    let mut storage = vec![0u64; (bytes as usize).div_ceil(size_of::<u64>())];
    let pointer = storage.as_mut_ptr().cast::<SYSTEM_CPU_SET_INFORMATION>();
    if unsafe { GetSystemCpuSetInformation(pointer, capacity, &mut bytes, process, 0) } == 0
        || bytes > capacity
    {
        return None;
    }
    let mut candidates = Vec::new();
    let mut offset = 0;
    while offset < bytes as usize {
        let next = unsafe { pointer.cast::<u8>().add(offset).cast::<u32>() };
        if bytes as usize - offset < 2 * size_of::<u32>() {
            return None;
        }
        let len = unsafe { next.read_unaligned() } as usize;
        let kind = unsafe { next.add(1).read_unaligned() };
        if len < 2 * size_of::<u32>() || len > bytes as usize - offset {
            return None;
        }
        if kind == CpuSetInformation as u32 && len >= size_of::<SYSTEM_CPU_SET_INFORMATION>() {
            let info = unsafe {
                next.cast::<SYSTEM_CPU_SET_INFORMATION>()
                    .read_unaligned()
                    .Anonymous
                    .CpuSet
            };
            let flags = u32::from(unsafe { info.Anonymous1.AllFlags });
            let available = (flags
                & (SYSTEM_CPU_SET_INFORMATION_PARKED | SYSTEM_CPU_SET_INFORMATION_REALTIME)
                == 0)
                && (flags & SYSTEM_CPU_SET_INFORMATION_ALLOCATED == 0
                    || flags & SYSTEM_CPU_SET_INFORMATION_ALLOCATED_TO_TARGET_PROCESS != 0);
            let mask = 1usize
                .checked_shl(u32::from(info.LogicalProcessorIndex))
                .unwrap_or(0);
            if info.Group == 0 && available && process_mask & system_mask & mask != 0 {
                candidates.push((info.CoreIndex, info.EfficiencyClass, mask));
            }
        }
        offset += len;
    }
    select(candidates, count)
}

fn select(mut candidates: Vec<(u8, u8, usize)>, count: usize) -> Option<Vec<usize>> {
    candidates.sort_unstable_by_key(|&(core, performance, mask)| {
        (std::cmp::Reverse(performance), core, mask)
    });
    let mut seen = [false; 256];
    let masks: Vec<_> = candidates
        .into_iter()
        .filter_map(|(core, _, mask)| {
            (!std::mem::replace(&mut seen[usize::from(core)], true)).then_some(mask)
        })
        .take(count)
        .collect();
    (masks.len() == count).then_some(masks)
}

pub(super) fn pin(mask: usize) -> Option<usize> {
    let thread = unsafe { GetCurrentThread() };
    if unsafe { SetThreadAffinityMask(thread, mask) } == 0 {
        return None;
    }
    let mut readback = GROUP_AFFINITY::default();
    if unsafe { GetThreadGroupAffinity(thread, &mut readback) } == 0 || readback.Group != 0 {
        return None;
    }
    Some(readback.Mask)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinct_cores_prefer_first_available_sibling_and_require_full_pool() {
        let observed = vec![(3, 0, 8), (0, 0, 1), (0, 0, 2), (7, 1, 16)];
        assert_eq!(select(observed.clone(), 3), Some(vec![16, 1, 8]));
        assert_eq!(select(observed, 4), None);
    }
}
