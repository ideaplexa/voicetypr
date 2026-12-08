use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-env-changed=VOIC36_UPSTREAM");
    println!("cargo:rerun-if-changed=native/bridge.cpp");
    println!("cargo:rerun-if-changed=native/CMakeLists.txt");
    let source = PathBuf::from(env::var_os("VOIC36_UPSTREAM").expect("UPSTREAM_NOT_CONFIGURED"));
    let revision = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&source)
        .output()
        .expect("UPSTREAM_UNAVAILABLE");
    assert_eq!(
        String::from_utf8_lossy(&revision.stdout).trim(),
        "45acbbae461c975622bdb6093176b6ddabd1b9ff",
        "UPSTREAM_REVISION_MISMATCH"
    );
    let clean = Command::new("git")
        .args(["diff", "--quiet", "HEAD", "--", "src", "include", "ggml"])
        .current_dir(&source)
        .status()
        .expect("UPSTREAM_UNAVAILABLE");
    assert!(clean.success(), "UPSTREAM_DIRTY");
    let target = env::var("TARGET").unwrap();
    let apple = target.contains("apple");
    let windows = target.contains("windows");
    let metal = env::var_os("CARGO_FEATURE_METAL").is_some() && apple;
    let mut config = cmake::Config::new("native");
    config
        .out_dir(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("native-graph"))
        .profile("Release")
        .define("VOIC36_UPSTREAM", &source)
        .define("BUILD_SHARED_LIBS", "OFF")
        .define("GGML_NATIVE", "OFF")
        .define("GGML_OPENMP", "OFF")
        .define("GGML_BLAS", "OFF")
        .define("GGML_METAL", if metal { "ON" } else { "OFF" })
        .define("GGML_METAL_EMBED_LIBRARY", "ON")
        .define("GGML_BUILD_TESTS", "OFF")
        .define("GGML_BUILD_EXAMPLES", "OFF")
        .define("GGML_BACKEND_DL", "OFF");
    if target.starts_with("x86_64") {
        for feature in ["AVX", "AVX2", "FMA", "F16C"] {
            config.define(
                format!("GGML_{feature}"),
                if windows { "ON" } else { "OFF" },
            );
        }
        for feature in ["AVX512", "BMI2"] {
            config.define(format!("GGML_{feature}"), "OFF");
        }
    }
    if windows {
        assert!(
            env::var("CARGO_CFG_TARGET_FEATURE")
                .unwrap_or_default()
                .split(',')
                .any(|feature| feature == "crt-static"),
            "WINDOWS_REQUIRES_STATIC_CRT"
        );
        config
            .static_crt(true)
            .define("CMAKE_MSVC_RUNTIME_LIBRARY", "MultiThreaded");
    }
    let dst = config.build();
    let mut bridge = cc::Build::new();
    if windows {
        bridge.static_crt(true);
    }
    bridge
        .cpp(true)
        .std("c++17")
        .include(source.join("src"))
        .include(source.join("include"))
        .include(source.join("ggml/include"))
        .file("native/bridge.cpp")
        .define("PARAKEET_VERSION", "\"voic36-pinned\"")
        .define("NDEBUG", None)
        .warnings(false)
        .compile("voic36_bridge");
    println!(
        "cargo:rustc-link-search=native={}",
        dst.join("lib").display()
    );
    for name in ["ggml", "ggml-cpu"] {
        println!("cargo:rustc-link-lib=static={name}");
    }
    if metal {
        println!("cargo:rustc-link-lib=static=ggml-metal");
        for framework in ["Metal", "MetalKit", "Foundation"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
    println!("cargo:rustc-link-lib=static=ggml-base");
    if target.contains("windows") {
        println!("cargo:rustc-link-lib=advapi32");
    }
    if apple {
        println!("cargo:rustc-link-lib=framework=Accelerate");
        println!("cargo:rustc-link-lib=c++");
    }
}
