use std::{
    collections::HashSet,
    env,
    ffi::OsStr,
    fs::File,
    io::{self, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant},
};

use rust_speech_cpu::{
    digest, Artifact, Backend, Frontend, LoadOptions, Model, ModelPins, Precision, Step, MODELS,
    SEMANTICS,
};
use serde::{Deserialize, Serialize};

const MAX_MODEL_BYTES: u64 = 3 << 30;
const MAX_MANIFEST_BYTES: u64 = 8 << 20;
const MAX_ROW_BYTES: usize = 16 << 10;
const MAX_ROWS: usize = 10_000;
const MAX_SAMPLES: u32 = 16_000 * 60;
const MAX_WAV_BYTES: u64 = MAX_SAMPLES as u64 * 4 + (64 << 10);

const ARGUMENTS: u32 = 1001;
const MODEL_READ: u32 = 1002;
const MODEL_HASH: u32 = 1003;
const MANIFEST: u32 = 1004;
const AUDIO: u32 = 1005;
const PCM_HASH: u32 = 1006;
const OUTPUT: u32 = 1007;
const PANIC: u32 = 1008;

type Result<T> = std::result::Result<T, u32>;

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum ClipId {
    Text(String),
    Number(u64),
}

#[derive(Deserialize)]
struct Clip {
    runtime_id: u32,
    clip_id: ClipId,
    language: String,
    file: PathBuf,
    samples: u32,
    pcm_sha256: String,
}

#[derive(Serialize)]
struct Row<'a, T> {
    runtime_id: u32,
    clip_id: &'a ClipId,
    language: &'a str,
    samples: u32,
    pcm_sha256: String,
    model: &'static str,
    model_sha256: &'a str,
    #[cfg(feature = "affine-bench")]
    #[serde(skip_serializing_if = "Option::is_none")]
    affine_fixture_sha256: Option<&'static str>,
    #[cfg(feature = "affine-bench")]
    #[serde(skip_serializing_if = "Option::is_none")]
    w7_table_sha256: Option<&'static str>,
    #[cfg(feature = "affine-bench")]
    #[serde(skip_serializing_if = "Option::is_none")]
    affine_kernel: Option<&'static str>,
    #[cfg(feature = "affine-bench")]
    #[serde(skip_serializing_if = "Option::is_none")]
    affine_fixture_load_ms: Option<f64>,
    #[cfg(feature = "affine-bench")]
    replay_policy: &'a str,
    #[cfg(feature = "affine-bench")]
    replay_pointwise: bool,
    precision: &'a str,
    frontend: &'a str,
    semantics: T,
    math_policy: &'static str,
    backend: &'a str,
    threads: u32,
    generation: u64,
    tokens: &'a [u32],
    text: &'a str,
    steps: &'a [Step],
    stage_ns: [u64; 3],
    model_read_hash_ms: f64,
    model_load_ms: f64,
    inference_ms: f64,
    wall_ms: f64,
    audio_seconds: f64,
}

fn bounded_bytes(path: &Path, cap: u64, error: u32) -> Result<Vec<u8>> {
    let mut file = File::open(path).map_err(|_| error)?;
    let meta = file.metadata().map_err(|_| error)?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > cap {
        return Err(error);
    }
    let len = usize::try_from(meta.len()).map_err(|_| error)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| error)?;
    (&mut file)
        .take(meta.len())
        .read_to_end(&mut bytes)
        .map_err(|_| error)?;
    if bytes.len() != len || file.read(&mut [0]).map_err(|_| error)? != 0 {
        return Err(error);
    }
    Ok(bytes)
}

fn hex_digest(bytes: &[u8]) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    let mut result = String::with_capacity(64);
    for byte in digest(bytes) {
        result.push(HEX[(byte >> 4) as usize] as char);
        result.push(HEX[(byte & 15) as usize] as char);
    }
    result
}

fn manifest(path: &Path) -> Result<Vec<Clip>> {
    let bytes = bounded_bytes(path, MAX_MANIFEST_BYTES, MANIFEST)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| MANIFEST)?;
    let mut rows = Vec::new();
    let mut ids = HashSet::new();
    for line in text.lines() {
        if rows.len() == MAX_ROWS || line.len() > MAX_ROW_BYTES {
            return Err(MANIFEST);
        }
        let row: Clip = serde_json::from_str(line).map_err(|_| MANIFEST)?;
        if !ids.insert(row.runtime_id)
            || matches!(&row.clip_id, ClipId::Text(id) if id.is_empty())
            || row.language.is_empty()
            || row.file.as_os_str().is_empty()
            || row.file.is_absolute()
            || !(1..=MAX_SAMPLES).contains(&row.samples)
            || row.pcm_sha256.len() != 64
            || !row
                .pcm_sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(MANIFEST);
        }
        rows.push(row);
    }
    if rows.is_empty() {
        return Err(MANIFEST);
    }
    Ok(rows)
}

fn audio(root: &Path, clip: &Clip) -> Result<(Vec<f32>, String)> {
    let path = root.join(&clip.file).canonicalize().map_err(|_| AUDIO)?;
    if !path.starts_with(root) {
        return Err(AUDIO);
    }
    let bytes = bounded_bytes(&path, MAX_WAV_BYTES, AUDIO)?;
    let mut wav = hound::WavReader::new(bytes.as_slice()).map_err(|_| AUDIO)?;
    let spec = wav.spec();
    if spec.channels != 1
        || spec.sample_rate != 16_000
        || spec.bits_per_sample != 32
        || spec.sample_format != hound::SampleFormat::Float
        || wav.len() != clip.samples
    {
        return Err(AUDIO);
    }
    let mut samples = Vec::with_capacity(clip.samples as usize);
    const PCM_DOMAIN: &[u8] = b"pcm-f32le-16000-mono-v1\0";
    let mut pcm = Vec::with_capacity(PCM_DOMAIN.len() + clip.samples as usize * 4);
    pcm.extend_from_slice(PCM_DOMAIN);
    for sample in wav.samples::<f32>() {
        let value = sample.map_err(|_| AUDIO)?;
        if !value.is_finite() {
            return Err(AUDIO);
        }
        samples.push(value);
        pcm.extend_from_slice(&value.to_le_bytes());
    }
    let actual_sha = hex_digest(&pcm);
    if samples.len() != clip.samples as usize || actual_sha != clip.pcm_sha256 {
        return Err(PCM_HASH);
    }
    Ok((samples, actual_sha))
}

#[cfg(unix)]
fn private_output(path: &Path) -> Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|_| OUTPUT)
}

#[cfg(windows)]
fn private_output(path: &Path) -> Result<File> {
    use std::os::windows::{ffi::OsStrExt, io::FromRawHandle};
    use windows_sys::Win32::{
        Foundation::{LocalFree, GENERIC_WRITE, INVALID_HANDLE_VALUE},
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
            },
            SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::{
            CreateFileW, GetVolumeInformationByHandleW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL,
        },
    };
    const FILE_PERSISTENT_ACLS: u32 = 8;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let sddl: Vec<u16> = "D:P(A;;FA;;;OW)\0".encode_utf16().collect();
    let mut descriptor = std::ptr::null_mut();
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(OUTPUT);
        }
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let handle = CreateFileW(
            wide.as_ptr(),
            GENERIC_WRITE,
            0,
            &attrs,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        );
        LocalFree(descriptor);
        if handle == INVALID_HANDLE_VALUE {
            return Err(OUTPUT);
        }
        let file = File::from_raw_handle(handle);
        let mut flags = 0;
        if GetVolumeInformationByHandleW(
            handle,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut flags,
            std::ptr::null_mut(),
            0,
        ) == 0
            || flags & FILE_PERSISTENT_ACLS == 0
        {
            return Err(OUTPUT);
        }
        Ok(file)
    }
}

#[cfg(not(any(unix, windows)))]
fn private_output(_: &Path) -> Result<File> {
    Err(OUTPUT)
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}

fn threads_arg(mut args: impl Iterator<Item = std::ffi::OsString>) -> Result<u32> {
    match args.next() {
        None => Ok(1),
        Some(flag) if flag == "--threads" => {
            let count = match args.next().as_deref().and_then(OsStr::to_str) {
                Some("1") => 1,
                Some("2") => 2,
                Some("4") => 4,
                Some("8") => 8,
                _ => return Err(ARGUMENTS),
            };
            if args.next().is_some() {
                return Err(ARGUMENTS);
            }
            Ok(count)
        }
        _ => Err(ARGUMENTS),
    }
}

fn run() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let model_path = args.next().ok_or(ARGUMENTS)?;
    let precision_arg = args.next().ok_or(ARGUMENTS)?;
    let frontend_arg = args.next().ok_or(ARGUMENTS)?;
    let manifest_path = PathBuf::from(args.next().ok_or(ARGUMENTS)?);
    let output_path = args.next().ok_or(ARGUMENTS)?;
    let threads = threads_arg(args)?;
    #[cfg(feature = "affine-bench")]
    let affine_fixture = env::var_os("VT_AFFINE_BENCH_WEIGHTS");
    #[cfg(feature = "affine-bench")]
    let replay_policy = if precision_arg == "compact-w7" {
        "w7".into()
    } else {
        env::var("VT_V7_REPLAY").unwrap_or_else(|_| "baseline".into())
    };
    #[cfg(feature = "affine-bench")]
    let replay_pointwise =
        precision_arg == "compact-w7" || env::var_os("VT_V7_KEEP_F32_POINTWISE").is_none();
    let (precision, precision_name, artifact): (_, _, fn(&ModelPins) -> &Artifact) =
        match precision_arg.to_str() {
            Some("f32") => (Precision::F32, "f32", |m| &m.f32),
            Some("rowq8") => (Precision::RowQ8, "rowq8", |m| &m.rowq8),
            #[cfg(feature = "affine-bench")]
            Some("compact-w7") => (Precision::RowQ8, "compact-w7", |m| &m.compact_w7),
            _ => return Err(ARGUMENTS),
        };
    let (frontend, frontend_name) = match frontend_arg.to_str() {
        Some("ggml-pinned") => (Frontend::GgmlPinned, "ggml-pinned"),
        Some("nemo240") => (Frontend::Nemo240, "nemo240"),
        _ => return Err(ARGUMENTS),
    };
    if !cfg!(any(unix, windows)) {
        return Err(OUTPUT);
    }
    let clips = manifest(&manifest_path)?;
    let root = manifest_path
        .parent()
        .filter(|p| p.as_os_str() != OsStr::new(""))
        .unwrap_or_else(|| Path::new("."))
        .canonicalize()
        .map_err(|_| MANIFEST)?;
    let verified_at = Instant::now();
    let bytes = bounded_bytes(Path::new(&model_path), MAX_MODEL_BYTES, MODEL_READ)?;
    let actual_sha = hex_digest(&bytes);
    let pins = MODELS
        .into_iter()
        .find(|&m| artifact(m).sha256 == actual_sha && artifact(m).bytes == bytes.len())
        .ok_or(MODEL_HASH)?;
    let verify_ms = ms(verified_at.elapsed());
    let load_at = Instant::now();
    let options = LoadOptions {
        precision,
        frontend,
        backend: Backend::Auto,
        max_samples: MAX_SAMPLES,
        threads,
    };
    #[cfg(feature = "affine-bench")]
    let (mut model, fixture_load) = if precision_name == "compact-w7" {
        if affine_fixture.is_some()
            || env::var_os("VT_BENCH_LAYER17_F32").is_some()
            || env::var_os("VT_BENCH_MATH").is_some()
            || env::var_os("VT_V7_REPLAY").is_some()
            || env::var_os("VT_V7_KEEP_F32_POINTWISE").is_some()
            || env::var_os("VT_V7_WIDENED").is_some()
            || env::var_os("VT_V7_W7_WEIGHTS").is_some()
        {
            return Err(ARGUMENTS);
        }
        (
            Model::load_compact_w7(&bytes, options).map_err(|e| e as u32)?,
            None,
        )
    } else if let Some(path) = affine_fixture.as_deref() {
        let (model, load) =
            Model::load_affine_benchmark(&bytes, options, Path::new(path)).map_err(|e| e as u32)?;
        (model, Some(load))
    } else {
        (Model::load(&bytes, options).map_err(|e| e as u32)?, None)
    };
    #[cfg(feature = "affine-bench")]
    if let Some(path) = env::var_os("VT_BENCH_LAYER17_F32") {
        model
            .set_benchmark_layer17(Path::new(&path))
            .map_err(|e| e as u32)?;
    }
    #[cfg(feature = "affine-bench")]
    let math_policy = if precision_name == "compact-w7" {
        "fast-f32-avx2-fma-v1"
    } else if let Some(mode) = env::var_os("VT_BENCH_MATH") {
        use rust_speech_cpu::MathMode;
        let (mode, label) = match mode.to_str() {
            Some("reference") => (MathMode::Reference, "libm-0.2.16-soft-selected-v1"),
            Some("fast") => (MathMode::Fast, "fast-f32-avx2-fma-v1"),
            _ => return Err(ARGUMENTS),
        };
        model.set_benchmark_math(mode).map_err(|e| e as u32)?;
        label
    } else {
        "libm-0.2.16-soft-selected-v1"
    };
    #[cfg(not(feature = "affine-bench"))]
    let math_policy = "libm-0.2.16-soft-selected-v1";
    #[cfg(not(feature = "affine-bench"))]
    let (model, fixture_load) = (Model::load(&bytes, options).map_err(|e| e as u32)?, None);
    drop(bytes);
    let load_ms = ms(load_at
        .elapsed()
        .saturating_sub(fixture_load.unwrap_or_default()));
    let backend = format!("{:?}", model.backend());
    #[cfg(feature = "affine-bench")]
    let affine_kernel = (fixture_load.is_some() || precision_name == "compact-w7")
        .then(|| model.affine_benchmark_kernel());
    #[cfg(feature = "affine-bench")]
    let w7_table_sha256 = if precision_name == "compact-w7" {
        Some(pins.compact_w7_table_sha256)
    } else if fixture_load.is_some() && replay_policy == "w7" {
        option_env!("VT_V7_W7_SHA")
    } else {
        None
    };
    let mut writer = BufWriter::new(private_output(Path::new(&output_path))?);
    for (index, clip) in clips.iter().enumerate() {
        let start = Instant::now();
        let (samples, pcm_sha256) = audio(&root, clip)?;
        let generation = index as u64 + 1;
        let inference_at = Instant::now();
        let session = model.session(generation).map_err(|e| e as u32)?;
        session.feed(&samples, true).map_err(|e| e as u32)?;
        let output = session.result().map_err(|e| e as u32)?;
        let inference = inference_at.elapsed();
        let row = Row {
            runtime_id: clip.runtime_id,
            clip_id: &clip.clip_id,
            language: &clip.language,
            samples: clip.samples,
            pcm_sha256,
            model: pins.name,
            model_sha256: &actual_sha,
            #[cfg(feature = "affine-bench")]
            affine_fixture_sha256: affine_fixture
                .as_ref()
                .map(|_| rust_speech_cpu::AFFINE_FIXTURE_SHA256),
            #[cfg(feature = "affine-bench")]
            w7_table_sha256,
            #[cfg(feature = "affine-bench")]
            affine_kernel,
            #[cfg(feature = "affine-bench")]
            affine_fixture_load_ms: fixture_load.map(ms),
            #[cfg(feature = "affine-bench")]
            replay_policy: &replay_policy,
            #[cfg(feature = "affine-bench")]
            replay_pointwise,
            precision: precision_name,
            frontend: frontend_name,
            semantics: SEMANTICS,
            math_policy,
            backend: &backend,
            threads,
            generation,
            tokens: &output.tokens,
            text: &output.text,
            steps: &output.steps,
            stage_ns: output.stage_ns,
            model_read_hash_ms: verify_ms,
            model_load_ms: load_ms,
            inference_ms: ms(inference),
            wall_ms: ms(start.elapsed()),
            audio_seconds: f64::from(clip.samples) / 16_000.0,
        };
        serde_json::to_writer(&mut writer, &row).map_err(|_| OUTPUT)?;
        writer.write_all(b"\n").map_err(|_| OUTPUT)?;
        writer.flush().map_err(|_| OUTPUT)?;
        let [front, encoder, decoder] = row.stage_ns;
        let _ = writeln!(
            io::stderr().lock(),
            "{} {} {} {} {}",
            generation,
            inference.as_nanos(),
            front,
            encoder,
            decoder
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    std::panic::set_hook(Box::new(|_| {
        let _ = writeln!(io::stderr().lock(), "{PANIC}");
    }));
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => {
            let _ = writeln!(io::stderr().lock(), "{code}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threads_option_reports_only_the_one_executed_thread() {
        for args in [vec![], vec!["--threads", "1"]] {
            assert_eq!(threads_arg(args.into_iter().map(Into::into)), Ok(1));
        }
        for args in [
            vec!["--threads"],
            vec!["--threads", "0"],
            vec!["--threads", "1", "extra"],
            vec!["--threads", "1", "--threads", "1"],
            vec!["--threads=1"],
            vec!["--threads", "01"],
            vec!["extra"],
        ] {
            assert_eq!(
                threads_arg(args.into_iter().map(Into::into)),
                Err(ARGUMENTS)
            );
        }
        for n in [2, 4, 8] {
            assert_eq!(
                threads_arg(["--threads".into(), n.to_string().into()].into_iter()),
                Ok(n)
            );
        }
    }
}
