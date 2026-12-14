use libc::qos_class_t::{QOS_CLASS_UNSPECIFIED, QOS_CLASS_USER_INITIATED};
use std::{ffi::CStr, mem::size_of, ptr::null_mut};

pub(super) fn performance_cores() -> Option<usize> {
    if sysctl(c"hw.nperflevels")? == 0 {
        return None;
    }
    let physical = sysctl(c"hw.perflevel0.physicalcpu")?;
    (physical > 0 && sysctl(c"hw.perflevel0.logicalcpu")? == physical).then_some(physical as usize)
}

fn sysctl(name: &CStr) -> Option<u32> {
    let mut value: libc::c_int = 0;
    let mut len = size_of::<libc::c_int>();
    let status = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&mut value as *mut libc::c_int).cast(),
            &mut len,
            null_mut(),
            0,
        )
    };
    if status != 0 || len != size_of::<libc::c_int>() {
        return None;
    }
    u32::try_from(value).ok()
}

pub(super) fn prefer_performance(_: usize) -> bool {
    if unsafe { libc::pthread_set_qos_class_self_np(QOS_CLASS_USER_INITIATED, 0) } != 0 {
        return false;
    }
    let mut class = QOS_CLASS_UNSPECIFIED;
    let mut relative = 0;
    (unsafe { libc::pthread_get_qos_class_np(libc::pthread_self(), &mut class, &mut relative) }
        == 0)
        && class as u32 == QOS_CLASS_USER_INITIATED as u32
        && relative == 0
}
