//! Only the large, variable-shape encoder uses the shared CPU arena. Keep
//! decoder allocations warm and never request shrinkage on a token step.
use ort::environment::Environment;
use ort::memory::{AllocationDevice, AllocatorType, MemoryInfo, MemoryType};
use ort::session::RunOptions;
use ort::AsPointer;
use std::sync::{Arc, OnceLock};

fn register() -> ort::Result<()> {
    let env = Environment::current()?;
    let cpu = MemoryInfo::new(
        AllocationDevice::CPU,
        0,
        AllocatorType::Arena,
        MemoryType::Default,
    )?;
    let api = ort::api();
    let mut cfg = std::ptr::null_mut();
    // SAFETY: ORT's safe CPU EP wrapper does not expose arena growth policy.
    // API 28 uses 1 for kSameAsRequested. Registration copies the config,
    // and the live environment owns the resulting allocator. Release the
    // temporary config on both registration success and failure.
    unsafe {
        ort::Error::result_from_status((api.CreateArenaCfg)(0, 1, -1, -1, &mut cfg))?;
        let status = (api.CreateAndRegisterAllocator)(env.ptr().cast_mut(), cpu.ptr(), cfg);
        (api.ReleaseArenaCfg)(cfg);
        ort::Error::result_from_status(status)
    }
}

/// Called after the verified DLL is initialized. If arena tuning is unavailable
/// the encoder still runs with ORT defaults.
pub(super) fn encoder_options() -> Option<Arc<RunOptions>> {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    if !*REGISTERED.get_or_init(|| register().is_ok()) {
        return None;
    }
    let mut options = RunOptions::new().ok()?;
    options
        .set("memory.enable_memory_arena_shrinkage", "cpu:0")
        .ok()?;
    Some(Arc::new(options))
}
