use super::{AffinityTopology, Core};
use std::{
    mem::{offset_of, size_of},
    ptr::null_mut,
};
use windows_sys::Win32::System::{
    SystemInformation::{
        CpuSetInformation, GetLogicalProcessorInformationEx, GetSystemCpuSetInformation,
        RelationProcessorCore, RelationProcessorPackage, GROUP_AFFINITY,
        LOGICAL_PROCESSOR_RELATIONSHIP, PROCESSOR_RELATIONSHIP, SYSTEM_CPU_SET_INFORMATION,
        SYSTEM_CPU_SET_INFORMATION_ALLOCATED,
        SYSTEM_CPU_SET_INFORMATION_ALLOCATED_TO_TARGET_PROCESS, SYSTEM_CPU_SET_INFORMATION_PARKED,
        SYSTEM_CPU_SET_INFORMATION_REALTIME, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    },
    Threading::{
        GetActiveProcessorCount, GetActiveProcessorGroupCount, GetCurrentProcess, GetCurrentThread,
        GetNumaHighestNodeNumber, GetProcessAffinityMask, GetProcessDefaultCpuSets,
        GetThreadGroupAffinity, GetThreadSelectedCpuSets, SetThreadAffinityMask,
    },
};

const PROCESSOR_OFFSET: usize = offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Anonymous);
const PROCESSOR_MINIMUM: usize = PROCESSOR_OFFSET + size_of::<PROCESSOR_RELATIONSHIP>();

pub(super) fn physical_masks(count: usize) -> Option<Vec<usize>> {
    if reported_hybrid_cpu() {
        return None;
    }
    let process = unsafe { GetCurrentProcess() };
    let mut defaults = 0;
    let mut highest_node = 0;
    let (mut allowed, mut active) = (0, 0);
    let groups = unsafe { GetActiveProcessorGroupCount() };
    if groups != 1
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
    let mut observed = 0;
    let mut eligible = 0;
    let mut baseline = None;
    let mut uniform_scheduling = true;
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
            let mask = 1usize.checked_shl(u32::from(info.LogicalProcessorIndex))?;
            if info.Group != 0 || info.NumaNodeIndex != 0 || observed & mask != 0 {
                return None;
            }
            observed |= mask;
            if (flags & (SYSTEM_CPU_SET_INFORMATION_PARKED | SYSTEM_CPU_SET_INFORMATION_REALTIME)
                == 0)
                && (flags & SYSTEM_CPU_SET_INFORMATION_ALLOCATED == 0
                    || flags & SYSTEM_CPU_SET_INFORMATION_ALLOCATED_TO_TARGET_PROCESS != 0)
            {
                eligible |= mask;
            }
            let scheduling = unsafe { info.Anonymous2.SchedulingClass };
            let (efficiency, base_scheduling) =
                *baseline.get_or_insert((info.EfficiencyClass, scheduling));
            if efficiency != info.EfficiencyClass {
                return None;
            }
            uniform_scheduling &= scheduling == base_scheduling;
        }
        offset += len;
    }
    if observed != active {
        return None;
    }
    let packages = processor_records(RelationProcessorPackage)?;
    let [package] = packages.as_slice() else {
        return None;
    };
    let cores = processor_records(RelationProcessorCore)?;
    AffinityTopology {
        groups,
        package_mask: package.mask,
        allowed,
        active,
        eligible,
        cores: &cores,
        uniform_scheduling,
        known_zen3: !uniform_scheduling && czn_or_barcelo(),
    }
    .select_masks(count)
}

#[cfg(target_arch = "x86_64")]
fn czn_or_barcelo() -> bool {
    use std::arch::x86_64::__cpuid;
    let vendor = unsafe { __cpuid(0) };
    if vendor.eax < 1 {
        return false;
    }
    let info = unsafe { __cpuid(1) };
    super::czn_signature([vendor.ebx, vendor.edx, vendor.ecx], info)
}

#[cfg(not(target_arch = "x86_64"))]
fn czn_or_barcelo() -> bool {
    false
}

fn processor_records(relationship: LOGICAL_PROCESSOR_RELATIONSHIP) -> Option<Vec<Core>> {
    let mut bytes = 0;
    unsafe { GetLogicalProcessorInformationEx(relationship, null_mut(), &mut bytes) };
    if !(PROCESSOR_MINIMUM..=64 * 1024).contains(&(bytes as usize)) {
        return None;
    }
    let mut buffer = vec![0u64; (bytes as usize).div_ceil(size_of::<u64>())];
    let capacity = bytes;
    if unsafe {
        GetLogicalProcessorInformationEx(relationship, buffer.as_mut_ptr().cast(), &mut bytes)
    } == 0
        || bytes > capacity
    {
        return None;
    }
    let raw = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), bytes as usize) };
    parse_processor_records(raw, relationship)
}

fn parse_processor_records(
    mut raw: &[u8],
    relationship: LOGICAL_PROCESSOR_RELATIONSHIP,
) -> Option<Vec<Core>> {
    let mut records = Vec::new();
    while raw.len() >= PROCESSOR_MINIMUM {
        let kind = i32::from_ne_bytes(raw[..4].try_into().ok()?);
        let size = u32::from_ne_bytes(raw[4..8].try_into().ok()?) as usize;
        if kind != relationship || !(PROCESSOR_MINIMUM..=raw.len()).contains(&size) {
            return None;
        }
        let row = unsafe {
            raw.as_ptr()
                .add(PROCESSOR_OFFSET)
                .cast::<PROCESSOR_RELATIONSHIP>()
                .read_unaligned()
        };
        let group = row.GroupMask[0];
        if row.GroupCount != 1 || group.Group != 0 {
            return None;
        }
        records.push(Core {
            group: group.Group,
            efficiency: row.EfficiencyClass,
            mask: group.Mask,
        });
        raw = &raw[size..];
    }
    (raw.is_empty() && !records.is_empty()).then_some(records)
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

#[cfg(all(test, target_arch = "x86_64"))]
#[test]
fn own_v3_admission_parses_bounded_native_core_records() {
    fn row(mask: u64) -> [u8; 48] {
        let mut bytes = [0; 48];
        bytes[..4].copy_from_slice(&RelationProcessorCore.to_le_bytes());
        bytes[4..8].copy_from_slice(&48u32.to_le_bytes());
        bytes[9] = 4;
        bytes[30..32].copy_from_slice(&1u16.to_le_bytes());
        bytes[32..40].copy_from_slice(&mask.to_le_bytes());
        bytes
    }
    let mut records = [row(3), row(12)].concat();
    let cores = parse_processor_records(&records, RelationProcessorCore).unwrap();
    assert_eq!(
        cores
            .iter()
            .map(|c| (c.group, c.efficiency, c.mask))
            .collect::<Vec<_>>(),
        [(0, 4, 3), (0, 4, 12)]
    );
    assert!(parse_processor_records(&records, RelationProcessorPackage).is_none());
    assert!(parse_processor_records(&records[..95], RelationProcessorCore).is_none());
    records[78] = 2;
    assert!(parse_processor_records(&records, RelationProcessorCore).is_none());
    records[78] = 1;
    records[88] = 1;
    assert!(parse_processor_records(&records, RelationProcessorCore).is_none());
}
