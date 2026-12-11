#![cfg(feature = "ort")]

//! The ORT pin. With `SPEECH_BENCH_ORT_LIB` pointing at this target's stock
//! v1.28.0 library, also loads it and checks its build commit.

use speech_bench::{failure::ORT_LIB, ort_arm};

#[test]
fn a_library_that_is_not_the_pinned_build_is_refused() {
    let dir = std::env::temp_dir().join(format!("speech-bench-ort-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let name = ort_arm::pin().map_or("libonnxruntime.so.1.28.0", |p| p.library);
    let fake = dir.join(name);
    std::fs::write(&fake, b"not onnxruntime").unwrap();
    assert_eq!(ort_arm::init_library(&fake).err(), Some(ORT_LIB));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_pinned_stock_library_loads_when_provided() {
    let Some(path) = std::env::var_os("SPEECH_BENCH_ORT_LIB") else {
        return;
    };
    let (pin, _) = ort_arm::init_library(std::path::Path::new(&path)).expect("pinned stock ORT");
    assert_eq!(pin.os, std::env::consts::OS);
}
