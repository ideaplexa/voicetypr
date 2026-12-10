use super::{select_masks, Cpu};
use std::{mem::size_of, ptr::null_mut};
use windows_sys::Win32::System::{
    SystemInformation::{
        CpuSetInformation, GetSystemCpuSetInformation, GROUP_AFFINITY, SYSTEM_CPU_SET_INFORMATION,
        SYSTEM_CPU_SET_INFORMATION_ALLOCATED,
        SYSTEM_CPU_SET_INFORMATION_ALLOCATED_TO_TARGET_PROCESS, SYSTEM_CPU_SET_INFORMATION_PARKED,
        SYSTEM_CPU_SET_INFORMATION_REALTIME,
    },
    Threading::{
        GetActiveProcessorCount, GetActiveProcessorGroupCount, GetCurrentProcess, GetCurrentThread,
        GetNumaHighestNodeNumber, GetProcessAffinityMask, GetProcessDefaultCpuSets,
        GetThreadGroupAffinity, GetThreadSelectedCpuSets, SetThreadAffinityMask,
    },
};

pub(super) fn physical_masks(count: usize) -> Option<Vec<usize>> {
    if reported_hybrid_cpu() {
        return None;
    }
    let process = unsafe { GetCurrentProcess() };
    let mut defaults = 0;
    let mut highest_node = 0;
    let (mut allowed, mut active) = (0, 0);
    if unsafe { GetActiveProcessorGroupCount() } != 1
        || unsafe { GetNumaHighestNodeNumber(&mut highest_node) } == 0
        || highest_node != 0
        || unsafe { GetProcessAffinityMask(process, &mut allowed, &mut active) } == 0
        || allowed == 0
        || allowed != active
        || unsafe { GetProcessDefaultCpuSets(process, null_mut(), 0, &mut defaults) } == 0
        || defaults != 0
        || active.count_ones() != unsafe { GetActiveProcessorCount(0) }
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
    let mut cpus = Vec::new();
    let mut offset = 0;
    while offset < bytes as usize {
        if bytes as usize - offset < 2 * size_of::<u32>() {
            return None;
        }
        let next = unsafe { pointer.cast::<u8>().add(offset).cast::<u32>() };
        let len = unsafe { next.read_unaligned() } as usize;
        let kind = unsafe { next.add(1).read_unaligned() };
        if len < 2 * size_of::<u32>() || len > bytes as usize - offset {
            return None;
        }
        if kind == CpuSetInformation as u32 {
            if len < size_of::<SYSTEM_CPU_SET_INFORMATION>() {
                return None;
            }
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
            cpus.push(Cpu {
                group: info.Group,
                node: info.NumaNodeIndex,
                core: info.CoreIndex,
                logical: info.LogicalProcessorIndex,
                efficiency: info.EfficiencyClass,
                scheduling: unsafe { info.Anonymous2.SchedulingClass },
                available,
            });
        }
        offset += len;
    }
    select_masks(&cpus, allowed, active, count)
}

fn reported_hybrid_cpu() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::{__cpuid, __cpuid_count};
        unsafe { __cpuid(0).eax >= 7 && __cpuid_count(7, 0).edx & (1 << 15) != 0 }
    }
    #[cfg(not(target_arch = "x86_64"))]
    true
}

pub(super) fn pin(mask: usize) -> bool {
    let thread = unsafe { GetCurrentThread() };
    let mut sets = 0;
    let mut affinity = GROUP_AFFINITY::default();
    if unsafe { GetThreadSelectedCpuSets(thread, null_mut(), 0, &mut sets) } == 0
        || sets != 0
        || unsafe { GetThreadGroupAffinity(thread, &mut affinity) } == 0
        || affinity.Group != 0
        || affinity.Mask & mask != mask
        || unsafe { SetThreadAffinityMask(thread, mask) } == 0
    {
        return false;
    }
    (unsafe { GetThreadGroupAffinity(thread, &mut affinity) != 0 })
        && affinity.Group == 0
        && affinity.Mask == mask
}
