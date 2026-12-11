fn main() {
    println!("cargo:rustc-check-cfg=cfg(cohere_native)");
    #[cfg(feature = "metal")]
    native();
}

#[cfg(feature = "metal")]
fn native() {
    use std::{env, path::PathBuf};
    let target = env::var("TARGET").unwrap();
    assert_eq!(
        target, "aarch64-apple-darwin",
        "the metal feature builds only for aarch64-apple-darwin"
    );
    println!("cargo:rerun-if-changed=native");
    println!("cargo:rerun-if-env-changed=VT_COHERE_UPSTREAM");
    let upstream = PathBuf::from(
        env::var_os("VT_COHERE_UPSTREAM")
            .expect("VT_COHERE_UPSTREAM must name the checkout made by native/upstream/fetch.sh"),
    );
    println!("cargo:rerun-if-changed={}", upstream.join("ggml").display());
    let out = env::var("OUT_DIR").unwrap();
    let dst = cmake::Config::new("native")
        .profile("Release")
        .define(
            "VT_COHERE_UPSTREAM",
            upstream
                .canonicalize()
                .expect("VT_COHERE_UPSTREAM must exist"),
        )
        .define("CMAKE_OSX_DEPLOYMENT_TARGET", "14.0")
        .define("BUILD_SHARED_LIBS", "OFF")
        .define("CMAKE_ARCHIVE_OUTPUT_DIRECTORY", &out)
        .define("CMAKE_ARCHIVE_OUTPUT_DIRECTORY_RELEASE", &out)
        .build_target("vt_cohere_native")
        .build();
    println!("cargo:rustc-link-search=native={}", dst.display());
    for lib in [
        "vt_cohere_native",
        "ggml",
        "ggml-cpu",
        "ggml-metal",
        "ggml-base",
    ] {
        println!("cargo:rustc-link-lib=static={lib}");
    }
    for framework in ["Metal", "MetalKit", "Foundation", "Accelerate"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    println!("cargo:rustc-link-lib=c++");
    println!("cargo:rustc-cfg=cohere_native");
}
