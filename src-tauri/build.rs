use std::path::Path;
#[cfg(target_os = "macos")]
use std::process::Command;

fn main() {
    // Set the deployment target to match our minimum system version
    println!("cargo:rustc-env=MACOSX_DEPLOYMENT_TARGET=14.0");

    // Build Swift Parakeet sidecar when the Rust target is macOS. The outer cfg
    // keeps this build script compilable on non-macOS hosts; the runtime target
    // check prevents a macOS host cross-compiling another OS from building it.
    #[cfg(target_os = "macos")]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
            let sidecar_dir = std::path::Path::new("../sidecar/parakeet-swift");
            let build_script = sidecar_dir.join("build.sh");
            let dist_dir = sidecar_dir.join("dist");
            let target_triple =
                std::env::var("TARGET").unwrap_or_else(|_| "aarch64-apple-darwin".to_string());

            if build_script.is_file() {
                println!("Building Swift Parakeet sidecar...");

                // Ensure dist directory exists
                std::fs::create_dir_all(&dist_dir).ok();

                let output = Command::new("bash")
                    .arg("build.sh")
                    .arg("release")
                    .arg("--if-stale")
                    .arg("--target")
                    .arg(&target_triple)
                    .current_dir(sidecar_dir)
                    .output();

                match output {
                    Ok(output) => {
                        if !output.status.success() {
                            panic!(
                                "Swift sidecar build failed ({}).\n--- swift build stdout ---\n{}\n--- swift build stderr ---\n{}",
                                output.status,
                                String::from_utf8_lossy(&output.stdout),
                                String::from_utf8_lossy(&output.stderr)
                            );
                        } else {
                            println!("Swift sidecar built successfully");

                            // Verify the binary exists
                            let binary_name = format!("parakeet-sidecar-{}", target_triple);
                            let binary_path = dist_dir.join(&binary_name);

                            if binary_path.is_file() {
                                println!(
                                    "Parakeet sidecar binary verified at: {}",
                                    binary_path.display()
                                );
                            } else {
                                panic!(
                                    "Expected Parakeet sidecar binary missing after successful build: {}",
                                    binary_path.display()
                                );
                            }
                        }
                    }
                    Err(e) => {
                        panic!("Failed to run Swift build script: {}", e);
                    }
                }
            } else {
                panic!(
                    "Swift sidecar build script missing: {}",
                    build_script.display()
                );
            }

            // Tell Cargo to re-run if Swift sources change
            println!("cargo:rerun-if-changed=../sidecar/parakeet-swift/Sources");
            println!("cargo:rerun-if-changed=../sidecar/parakeet-swift/Package.swift");
            println!("cargo:rerun-if-changed=../sidecar/parakeet-swift/Package.resolved");
            println!("cargo:rerun-if-changed=../sidecar/parakeet-swift/build.sh");
        }
    }

    if std::env::var("VOICETYPR_REQUIRE_VULKAN_SIDECAR").as_deref() == Ok("1") {
        let sidecar_dir = Path::new("../sidecar/whisper-vulkan/dist");
        let sidecar_exe = sidecar_dir.join("whisper-vulkan-sidecar-x86_64-pc-windows-msvc.exe");
        if !sidecar_exe.exists() {
            panic!(
                "Whisper Vulkan sidecar not found: {}",
                sidecar_exe.display()
            );
        }
    }

    // Linker map for the main executable only (CI's static-ORT check). As a
    // RUSTFLAGS link-arg it also reaches build scripts and other linked outputs,
    // which link in parallel into the same file (LNK1104) or overwrite it.
    println!("cargo:rerun-if-env-changed=VOICETYPR_MAIN_MAP");
    if let Ok(map) = std::env::var("VOICETYPR_MAIN_MAP") {
        if !map.is_empty() && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            println!("cargo:rustc-link-arg-bin=voicetypr=/MAP:{map}");
        }
    }

    // 8 MiB main-thread stack reserve (MOI-1674): Tauri builds each IPC command
    // future on the main thread, and beta 21's invoke handler (659 KB) plus its
    // largest command chain reach 2.2 MB against the 1 MiB MSVC default.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bin=voicetypr=/STACK:8388608");
    }

    // Tauri validates `bundle.resources` paths at COMPILE time (generate_context!
    // / tauri-build, which auto-merges tauri.windows.conf.json for the Windows
    // target). We ship voicetypr.pdb (debug symbols) as a resource, but it is a
    // BUILD OUTPUT of this very compile: scripts/stage-windows-pdb.cjs
    // (beforeBundleCommand) copies the real PDB into place only at bundle time --
    // too late for this validation, and absent entirely in a plain `cargo build`
    // (the CI compile check). Create a placeholder now so validation passes; the
    // real PDB overwrites it before bundling.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let pdb_resource = Path::new("windows/resources/voicetypr.pdb");
        if !pdb_resource.exists() {
            if let Some(dir) = pdb_resource.parent() {
                std::fs::create_dir_all(dir).ok();
            }
            std::fs::File::create(pdb_resource).ok();
        }
    }

    // A standalone app ACL would also require grants for every existing IPC.
    // Keep the pairing permission isolated to the main window.
    tauri_build::try_build(tauri_build::Attributes::new().plugin(
        "mobile-pairing",
        tauri_build::InlinedPlugin::new().commands(&["get_remote_pairing_qr_payload"]),
    ))
    .expect("failed to build Tauri application")
}
