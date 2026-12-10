fn main() {
    println!("cargo::rustc-check-cfg=cfg(kleidiai_sme)");
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if arch != "aarch64" || !matches!(os.as_str(), "macos" | "ios" | "linux" | "android") {
        return;
    }
    let files = [
        "third_party/kleidiai/kai_matmul_clamp_f32_f32p2vlx1_f32p2vlx1biasf32_sme2_mopa_asm.S",
        "third_party/kleidiai/kai_lhs_pack_f32p2vlx1_f32_sme_asm.S",
        "third_party/kleidiai/kai_rhs_pack_nxk_f32p2vlx1biasf32_f32_f32_sme_asm.S",
    ];
    for file in files {
        println!("cargo::rerun-if-changed={file}");
    }
    cc::Build::new()
        .files(files)
        .flag("-march=armv9-a+sve2")
        .compile("kleidiai_sme");
    println!("cargo::rustc-cfg=kleidiai_sme");
}
