pub mod cache;
pub(crate) mod decode_ahead;
pub(crate) mod decode_stream;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) mod eager_final;
pub mod gpu_sidecar;
pub mod languages;
pub mod manager;
#[cfg(not(all(target_os = "windows", target_arch = "aarch64")))]
pub(crate) mod threads;
pub mod transcriber;

/// Typed error returned when an x86/x86_64 CPU lacks the AVX/AVX2/FMA/F16C
/// instructions required by the pinned non-native ggml/whisper.cpp build.
pub(crate) const CPU_ISA_UNSUPPORTED_ERROR: &str =
    "cpu_isa_unsupported: This CPU lacks AVX2/FMA/F16C instructions required for Whisper.";

#[cfg(test)]
thread_local! {
    static FORCE_CPU_UNSUPPORTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Matches the pinned non-native ggml x86 build, including OS-enabled AVX state.
/// Shared by both Silero VAD (ggml) and Whisper (in-process + Vulkan sidecar).
pub(crate) fn cpu_supported() -> bool {
    #[cfg(test)]
    if FORCE_CPU_UNSUPPORTED.get() {
        return false;
    }
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        std::is_x86_feature_detected!("avx")
            && std::is_x86_feature_detected!("avx2")
            && std::is_x86_feature_detected!("fma")
            && std::is_x86_feature_detected!("f16c")
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        true
    }
}

pub(crate) fn ensure_cpu_supported() -> Result<(), String> {
    if cpu_supported() {
        Ok(())
    } else {
        Err(CPU_ISA_UNSUPPORTED_ERROR.to_string())
    }
}

#[cfg(test)]
pub(crate) fn with_unsupported_cpu_for_test<T>(f: impl FnOnce() -> T) -> T {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            FORCE_CPU_UNSUPPORTED.set(self.0);
        }
    }
    let _reset = Reset(FORCE_CPU_UNSUPPORTED.replace(true));
    f()
}
