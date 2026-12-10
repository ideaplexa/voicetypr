fn finite32(x: f32) -> f32 {
    if x.is_nan() {
        f32::from_bits(0x7fc00000)
    } else {
        x
    }
}
fn finite64(x: f64) -> f64 {
    if x.is_nan() {
        f64::from_bits(0x7ff8000000000000)
    } else {
        x
    }
}
pub(crate) fn expf(x: f32) -> f32 {
    finite32(libm::expf(x))
}
pub(crate) fn sinf(x: f32) -> f32 {
    finite32(libm::sinf(x))
}
pub(crate) fn cosf(x: f32) -> f32 {
    finite32(libm::cosf(x))
}
pub(crate) fn tanhf(x: f32) -> f32 {
    finite32(libm::tanhf(x))
}
pub(crate) fn sin(x: f64) -> f64 {
    finite64(libm::sin(x))
}
pub(crate) fn cos(x: f64) -> f64 {
    finite64(libm::cos(x))
}

pub(crate) fn environment_supported() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        let mut mode = 0u32;
        unsafe {
            std::arch::asm!("stmxcsr [{}]",in(reg)&mut mode,options(nostack,preserves_flags));
        }
        mode & ((3 << 13) | (1 << 15) | (1 << 6)) == 0
    }
    #[cfg(target_arch = "aarch64")]
    {
        let mode: u64;
        unsafe {
            std::arch::asm!("mrs {}, fpcr",out(reg)mode,options(nomem,nostack,preserves_flags));
        }
        mode & ((3 << 22) | (1 << 24) | (1 << 19)) == 0
    }
    #[cfg(target_arch = "wasm32")]
    {
        true
    }
    #[cfg(not(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "wasm32"
    )))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn three_platform_golden_finite_zero_subnormal_and_special_bits() {
        let cases: [(u64, [u32; 4], [u64; 2]); 8] = [
            (
                0x4022cb0260000000,
                [0x463c38b4, 0x3ce79a0c, 0xbf7fe5ce, 0x3f800000],
                [0x3f9cf3418fff95b9, 0xbfeffcb9b79f0030],
            ),
            (
                0x3fef6839a0000000,
                [0x402ac6cb, 0x3f54d12e, 0x3f0e48d4, 0x3f40f2aa],
                [0x3fea9a25c9ba29ff, 0x3fe1c91a8dc79e0c],
            ),
            (0, [0x3f800000, 0, 0x3f800000, 0], [0, 0x3ff0000000000000]),
            (
                0x8000000000000000,
                [0x3f800000, 0x80000000, 0x3f800000, 0x80000000],
                [0x8000000000000000, 0x3ff0000000000000],
            ),
            (
                0x7ff0000000000000,
                [0x7f800000, 0x7fc00000, 0x7fc00000, 0x3f800000],
                [0x7ff8000000000000, 0x7ff8000000000000],
            ),
            (0x7ff8000000000000, [0x7fc00000; 4], [0x7ff8000000000000; 2]),
            (
                0x36a0000000000000,
                [0x3f800000, 1, 0x3f800000, 1],
                [0x36a0000000000000, 0x3ff0000000000000],
            ),
            (1, [0x3f800000, 0, 0x3f800000, 0], [1, 0x3ff0000000000000]),
        ];
        assert!(environment_supported());
        for (x, a, b) in cases {
            let x = f64::from_bits(x);
            assert_eq!(
                [
                    expf(x as f32),
                    sinf(x as f32),
                    cosf(x as f32),
                    tanhf(x as f32)
                ]
                .map(f32::to_bits),
                a
            );
            assert_eq!([sin(x), cos(x)].map(f64::to_bits), b);
        }
    }
}
