use super::{select_masks, Cpu};
use std::{mem::size_of, ptr::null_mut};
use windows_sys::Win32::System::{
    SystemInformation::{
        CpuSetInformation, GetLogicalProcessorInformationEx, GetSystemCpuSetInformation,
        RelationProcessorPackage, GROUP_AFFINITY, SYSTEM_CPU_SET_INFORMATION,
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
    let known_zen3 = zen3_waiver(active.count_ones(), czn_or_barcelo, single_package);
    select_masks(&cpus, allowed, active, count, known_zen3)
}

fn zen3_waiver(
    logical: u32,
    signature: impl FnOnce() -> bool,
    package: impl FnOnce() -> bool,
) -> bool {
    logical == 16 && signature() && package()
}

#[cfg(any(target_arch = "x86_64", test))]
fn czn_signature(vendor: [u32; 3], eax: u32, ecx: u32) -> bool {
    vendor == [0x6874_7541, 0x6974_6e65, 0x444d_4163] && eax == 0x00a5_0f00 && ecx & (1 << 31) == 0
}

#[cfg(target_arch = "x86_64")]
fn czn_or_barcelo() -> bool {
    use std::arch::x86_64::__cpuid;
    let vendor = unsafe { __cpuid(0) };
    if vendor.eax < 1 {
        return false;
    }
    let info = unsafe { __cpuid(1) };
    czn_signature([vendor.ebx, vendor.edx, vendor.ecx], info.eax, info.ecx)
}

#[cfg(not(target_arch = "x86_64"))]
fn czn_or_barcelo() -> bool {
    false
}

fn single_package() -> bool {
    let mut bytes = 0;
    unsafe { GetLogicalProcessorInformationEx(RelationProcessorPackage, null_mut(), &mut bytes) };
    if !(8..=64 * 1024).contains(&bytes) {
        return false;
    }
    let mut buffer = vec![0u64; (bytes as usize).div_ceil(size_of::<u64>())];
    let capacity = bytes;
    if unsafe {
        GetLogicalProcessorInformationEx(
            RelationProcessorPackage,
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    } == 0
        || bytes < 8
        || bytes > capacity
    {
        return false;
    }
    let header = buffer[0].to_le_bytes();
    i32::from_le_bytes(header[..4].try_into().unwrap()) == RelationProcessorPackage
        && u32::from_le_bytes(header[4..].try_into().unwrap()) == bytes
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

#[cfg(test)]
mod tests {
    #[test]
    fn own_v3_waiver_rejects_unknown_topology_and_signatures() {
        let amd = [0x6874_7541, 0x6974_6e65, 0x444d_4163];
        let known = || super::czn_signature(amd, 0x00a5_0f00, 0);
        assert!(super::zen3_waiver(16, known, || true));
        assert!(!super::zen3_waiver(12, known, || true));
        assert!(!super::zen3_waiver(16, known, || false));
        assert!(!super::zen3_waiver(
            16,
            || super::czn_signature(amd, 0x00a7_0f80, 0),
            || true
        ));
        assert!(!super::zen3_waiver(
            16,
            || super::czn_signature(amd, 0x00a5_0f00, 1 << 31),
            || true
        ));
        assert!(!super::zen3_waiver(
            16,
            || super::czn_signature([0; 3], 0x00a5_0f00, 0),
            || true
        ));
    }
}
