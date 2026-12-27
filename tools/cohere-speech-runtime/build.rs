fn main() {
    println!("cargo:rustc-check-cfg=cfg(cohere_native)");
    #[cfg(feature = "cpu")]
    native(cfg!(feature = "metal"));
}

#[cfg(feature = "cpu")]
fn native(metal: bool) {
    use std::{env, path::PathBuf};
    let target = env::var("TARGET").unwrap();
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap();
    assert!(
        !metal || target == "aarch64-apple-darwin",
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
    // `canonicalize` returns a `\\?\` path on Windows, which CMake cannot read.
    let upstream = if os == "windows" {
        std::path::absolute(upstream)
    } else {
        upstream.canonicalize()
    }
    .expect("VT_COHERE_UPSTREAM must exist");
    let mut config = cmake::Config::new("native");
    config
        .profile("Release")
        .define("VT_COHERE_UPSTREAM", upstream)
        .define("VT_BACKEND_METAL", if metal { "ON" } else { "OFF" })
        .define("BUILD_SHARED_LIBS", "OFF")
        .define("CMAKE_ARCHIVE_OUTPUT_DIRECTORY", &out)
        .define("CMAKE_ARCHIVE_OUTPUT_DIRECTORY_RELEASE", &out)
        .build_target("vt_cohere_native");
    if os == "macos" {
        config.define("CMAKE_OSX_DEPLOYMENT_TARGET", "14.0");
    }
    let dst = config.build();
    println!("cargo:rustc-link-search=native={}", dst.display());
    for lib in ["vt_cohere_native", "ggml", "ggml-cpu"]
        .into_iter()
        .chain(metal.then_some("ggml-metal"))
        .chain(["ggml-base"])
    {
        println!("cargo:rustc-link-lib=static={lib}");
    }
    match os.as_str() {
        "macos" | "ios" => {
            println!("cargo:rustc-link-lib=framework=Accelerate");
            if metal {
                for framework in ["Metal", "MetalKit", "Foundation"] {
                    println!("cargo:rustc-link-lib=framework={framework}");
                }
            }
            println!("cargo:rustc-link-lib=c++");
        }
        // ggml-cpu reads the processor name from the registry.
        "windows" => println!("cargo:rustc-link-lib=advapi32"),
        "android" => println!("cargo:rustc-link-lib=c++_shared"),
        _ => println!("cargo:rustc-link-lib=stdc++"),
    }
    println!("cargo:rustc-cfg=cohere_native");
}
