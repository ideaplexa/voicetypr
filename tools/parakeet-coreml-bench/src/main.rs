//! Core ML (Neural Engine) Parakeet V3 encoder arm beside the own CPU runtime
//! and the shipped FluidAudio sidecar. Output is limited to exit codes,
//! counters, timings, counts and digests: never audio, text, paths or ids.

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod bucket;
#[cfg(target_os = "macos")]
mod commands;
#[cfg(target_os = "macos")]
mod engines;
mod score;
#[cfg(target_os = "macos")]
mod shim;

use std::{path::PathBuf, process::ExitCode};

fn read_f32(path: &PathBuf) -> Result<Vec<f32>, &'static str> {
    let bytes = std::fs::read(path).map_err(|_| "READ")?;
    if bytes.len() % 4 != 0 {
        return Err("READ");
    }
    Ok(bytes
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect())
}

fn write_f32(path: &PathBuf, values: &[f32]) -> Result<(), &'static str> {
    let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    std::fs::write(path, bytes).map_err(|_| "WRITE")
}

/// `mel WINDOW.f32 FILTERBANK.f32 PCM.f32 OUT.f32`: the product frontend on raw
/// mono 16 kHz f32le PCM, written frame-major [frames, 128]; prints frames.
fn mel(args: &[String]) -> Result<(), &'static str> {
    let [window, filterbank, pcm, out] = args else {
        return Err("ARGUMENTS");
    };
    let window = read_f32(&window.into())?;
    let filterbank = read_f32(&filterbank.into())?;
    let pcm = read_f32(&pcm.into())?;
    let (data, frames) =
        rust_speech_cpu::parakeet_features(&window, &filterbank, &pcm).map_err(|_| "FRONTEND")?;
    write_f32(&out.into(), &data)?;
    println!("{frames}");
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("mel") => mel(&args[1..]),
        Some("score") => score::run(&args[1..]),
        #[cfg(target_os = "macos")]
        Some(command) => commands::run(command, &args[1..]),
        _ => Err("ARGUMENTS"),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => {
            eprintln!("{code}");
            ExitCode::FAILURE
        }
    }
}
