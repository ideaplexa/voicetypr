use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::{c_char, c_void, CString},
    fs::File,
    io::{BufRead, BufReader, BufWriter, Read, Write},
    marker::PhantomData,
    path::Path,
    ptr::NonNull,
    rc::Rc,
    time::Instant,
};

mod cli;

extern "C" {
    fn vs_load(file: *const c_char, gpu: i32) -> *mut c_void;
    fn vs_free(ctx: *mut c_void);
    fn vs_prepare(ctx: *mut c_void, samples: *const f32, count: i32, threads: i32) -> i32;
    fn vs_predict(ctx: *mut c_void, token: i32, threads: i32) -> i32;
    fn vs_joint(ctx: *mut c_void, frame: i32, threads: i32, out: *mut f32, length: i32) -> i32;
    fn vs_config(ctx: *mut c_void, values: *mut i32, capacity: i32) -> i32;
    fn vs_piece(ctx: *mut c_void, token: i32, first: bool, out: *mut c_char, capacity: i32) -> i32;
    fn vs_native(
        ctx: *mut c_void,
        samples: *const f32,
        count: i32,
        threads: i32,
        out: *mut i32,
        capacity: i32,
    ) -> i32;
}

type Result<T> = std::result::Result<T, &'static str>;
const MODEL_SHA256: &str = "833bffc9513b2cae867ee9e51633cfd11e4d51aaa5597c8ac02159385a2b426f";

struct Session {
    native: NonNull<c_void>,
    threads: i32,
    blank: usize,
    symbol_limit: usize,
    durations: Vec<usize>,
    _thread_bound: PhantomData<Rc<()>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe { vs_free(self.native.as_ptr()) }
    }
}

impl Session {
    fn load(path: &str, gpu: bool, threads: i32) -> Result<Self> {
        let file = CString::new(path).map_err(|_| "MODEL_ARGUMENT")?;
        let native = NonNull::new(unsafe { vs_load(file.as_ptr(), i32::from(gpu)) })
            .ok_or("MODEL_OR_BACKEND_UNAVAILABLE")?;
        let mut session = Self {
            native,
            threads,
            blank: 0,
            symbol_limit: 0,
            durations: Vec::new(),
            _thread_bound: PhantomData,
        };
        let mut config = [0_i32; 35];
        if unsafe { vs_config(native.as_ptr(), config.as_mut_ptr(), config.len() as i32) } != 0
            || !(1..=65536).contains(&config[0])
            || !(1..=100).contains(&config[1])
            || !(1..=32).contains(&config[2])
        {
            return Err("MODEL_CONFIG");
        }
        session.blank = config[0] as usize;
        session.symbol_limit = config[1] as usize;
        session.durations = config[3..3 + config[2] as usize]
            .iter()
            .map(|v| usize::try_from(*v).map_err(|_| "MODEL_DURATION"))
            .collect::<Result<_>>()?;
        Ok(session)
    }

    fn predict(&mut self, token: usize) -> Result<()> {
        if unsafe { vs_predict(self.native.as_ptr(), token as i32, self.threads) } != 0 {
            return Err("PREDICT_FAILED");
        }
        Ok(())
    }

    fn transcribe(&mut self, samples: &[f32], native: bool) -> Result<Vec<i32>> {
        if samples.len() < 320
            || samples.len() > 16000 * 60
            || samples.iter().any(|v| !v.is_finite())
        {
            return Err("AUDIO_RANGE");
        }
        if native {
            let mut tokens = vec![0; 16384];
            let count = unsafe {
                vs_native(
                    self.native.as_ptr(),
                    samples.as_ptr(),
                    samples.len() as i32,
                    self.threads,
                    tokens.as_mut_ptr(),
                    tokens.len() as i32,
                )
            };
            if count < 0 {
                return Err("NATIVE_DECODE_FAILED");
            }
            tokens.truncate(count as usize);
            return Ok(tokens);
        }
        let frames = unsafe {
            vs_prepare(
                self.native.as_ptr(),
                samples.as_ptr(),
                samples.len() as i32,
                self.threads,
            )
        };
        if frames <= 0 {
            return Err("ENCODER_FAILED");
        }
        self.predict(self.blank)?;
        let mut frame = 0;
        let mut symbols = 0;
        let mut output = Vec::new();
        let mut logits = vec![0_f32; self.blank + 1 + self.durations.len()];
        while frame < frames as usize {
            if unsafe {
                vs_joint(
                    self.native.as_ptr(),
                    frame as i32,
                    self.threads,
                    logits.as_mut_ptr(),
                    logits.len() as i32,
                )
            } != 0
            {
                return Err("JOINT_FAILED");
            }
            let token = argmax(&logits[..=self.blank])?;
            let duration = self.durations[argmax(&logits[self.blank + 1..])?];
            if token == self.blank {
                frame += duration.max(1);
                symbols = 0;
                continue;
            }
            output.push(token as i32);
            if output.len() > 16384 {
                return Err("TOKEN_LIMIT");
            }
            self.predict(token)?;
            if duration > 0 {
                frame += duration;
                symbols = 0;
            } else {
                symbols += 1;
                if symbols >= self.symbol_limit {
                    frame += 1;
                    symbols = 0;
                }
            }
        }
        Ok(output)
    }

    fn text(&self, tokens: &[i32]) -> Result<String> {
        let mut bytes = Vec::new();
        for token in tokens {
            let mut piece = [0_u8; 4096];
            let count = unsafe {
                vs_piece(
                    self.native.as_ptr(),
                    *token,
                    bytes.is_empty(),
                    piece.as_mut_ptr().cast(),
                    piece.len() as i32,
                )
            };
            if count < 0 {
                return Err("TOKEN_DECODE");
            }
            bytes.extend_from_slice(&piece[..count as usize]);
        }
        String::from_utf8(bytes).map_err(|_| "TOKEN_UTF8")
    }
}

fn argmax(values: &[f32]) -> Result<usize> {
    if values.is_empty() || values.iter().any(|value| !value.is_finite()) {
        return Err("NONFINITE_LOGITS");
    }
    let mut best = 0;
    for i in 1..values.len() {
        if values[i] > values[best] {
            best = i;
        }
    }
    Ok(best)
}

#[derive(Deserialize)]
struct Clip {
    id: u32,
    wav: String,
    #[serde(default)]
    file: String,
    #[serde(default)]
    lang: String,
}

#[derive(Serialize)]
struct Row {
    id: u32,
    engine: &'static str,
    model: &'static str,
    model_sha256: &'static str,
    backend: String,
    decoder: String,
    threads: i32,
    file: String,
    lang: String,
    rep: u8,
    status: &'static str,
    tokens: Vec<i32>,
    text: String,
    audio_ms: f64,
    audio_sha256: String,
    audio_seconds: f64,
    wall_ms: f64,
    processing_ms: f64,
    inference_ms: f64,
    load_before: Option<f64>,
    load_after: Option<f64>,
}

fn audio(path: &Path) -> Result<Vec<f32>> {
    let mut reader = hound::WavReader::open(path).map_err(|_| "AUDIO_OPEN")?;
    let spec = reader.spec();
    if spec.channels != 1 || spec.sample_rate != 16000 || reader.duration() > 16000 * 60 {
        return Err("AUDIO_FORMAT");
    }
    match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Float, 32) => reader
            .samples::<f32>()
            .map(|s| s.map_err(|_| "AUDIO_DECODE"))
            .collect(),
        (hound::SampleFormat::Int, 16) => reader
            .samples::<i16>()
            .map(|s| {
                s.map(|v| f32::from(v) / 32768.0)
                    .map_err(|_| "AUDIO_DECODE")
            })
            .collect(),
        _ => Err("AUDIO_FORMAT"),
    }
}

fn peak_rss_bytes() -> Option<u64> {
    #[cfg(unix)]
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut usage) != 0 {
            return None;
        }
        let scale = if cfg!(target_os = "macos") { 1 } else { 1024 };
        return Some(usage.ru_maxrss as u64 * scale);
    }
    #[cfg(not(unix))]
    None
}

fn host_load() -> Option<f64> {
    #[cfg(unix)]
    unsafe {
        let mut load = 0.0;
        return (libc::getloadavg(&mut load, 1) == 1).then_some(load);
    }
    #[cfg(not(unix))]
    None
}

fn private_output(path: &str) -> Result<File> {
    #[cfg(not(windows))]
    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(path).map_err(|_| "OUTPUT_OPEN")
    }
    #[cfg(windows)]
    unsafe {
        use std::os::windows::{ffi::OsStrExt, io::FromRawHandle};
        use windows_sys::Win32::{
            Foundation::{CloseHandle, LocalFree, GENERIC_WRITE, INVALID_HANDLE_VALUE},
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
        const FILE_PERSISTENT_ACLS: u32 = 0x0000_0008;
        let sddl: Vec<u16> = "D:P(A;;FA;;;OW)\0".encode_utf16().collect();
        let mut descriptor = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err("OUTPUT_SECURITY");
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let wide: Vec<u16> = std::ffi::OsStr::new(path)
            .encode_wide()
            .chain(Some(0))
            .collect();
        let handle = CreateFileW(
            wide.as_ptr(),
            GENERIC_WRITE,
            0,
            &attributes,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        );
        LocalFree(descriptor);
        if handle == INVALID_HANDLE_VALUE {
            return Err("OUTPUT_OPEN");
        }
        let mut flags = 0_u32;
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
            CloseHandle(handle);
            return Err("OUTPUT_ACL_UNSUPPORTED");
        }
        Ok(File::from_raw_handle(handle))
    }
}

fn verify_model(path: &str) -> Result<()> {
    let mut input = File::open(path).map_err(|_| "MODEL_OPEN")?;
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 65536];
    loop {
        let count = input.read(&mut buffer).map_err(|_| "MODEL_READ")?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    if format!("{:x}", digest.finalize()) != MODEL_SHA256 {
        return Err("MODEL_HASH");
    }
    Ok(())
}

fn median(sorted: &[f64]) -> f64 {
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 0 {
        (sorted[middle - 1] + sorted[middle]) / 2.0
    } else {
        sorted[middle]
    }
}

fn audio_digest(samples: &[f32]) -> String {
    let mut digest = Sha256::new();
    digest.update(b"pcm-f32le-16000-mono-v1\0");
    for sample in samples {
        digest.update(sample.to_le_bytes());
    }
    format!("{:x}", digest.finalize())
}

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    let threads = cli::threads(&args)?;
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    if !std::is_x86_feature_detected!("avx2")
        || !std::is_x86_feature_detected!("fma")
        || !std::is_x86_feature_detected!("f16c")
    {
        return Err("CPU_UNSUPPORTED");
    }
    let manifest = BufReader::new(File::open(&args[4]).map_err(|_| "MANIFEST_OPEN")?);
    let clips: Vec<Clip> = manifest
        .lines()
        .map(|line| {
            serde_json::from_str(&line.map_err(|_| "MANIFEST_READ")?).map_err(|_| "MANIFEST_FORMAT")
        })
        .collect::<Result<_>>()?;
    if clips.is_empty() || clips.len() > 100 {
        return Err("MANIFEST_COUNT");
    }
    let mut output = BufWriter::new(private_output(&args[5])?);
    let start = Instant::now();
    verify_model(&args[3])?;
    let verification_ms = start.elapsed().as_secs_f64() * 1000.0;
    let native_start = Instant::now();
    let mut session = Session::load(&args[3], args[1] == "metal", threads)?;
    let native_load_ms = native_start.elapsed().as_secs_f64() * 1000.0;
    let load_ms = start.elapsed().as_secs_f64() * 1000.0;
    let mut times = Vec::new();
    let mut timing_valid = true;
    let batch_start = Instant::now();
    for clip in &clips {
        if batch_start.elapsed().as_secs() > 19 * 60 {
            return Err("BATCH_TIME_LIMIT");
        }
        let wall_start = Instant::now();
        let samples = audio(Path::new(&clip.wav))?;
        let audio_sha256 = audio_digest(&samples);
        let load_before = host_load();
        let start = Instant::now();
        let tokens = session.transcribe(&samples, args[2] == "native")?;
        let text = session.text(&tokens)?;
        let inference_ms = start.elapsed().as_secs_f64() * 1000.0;
        let load_after = host_load();
        timing_valid &= load_before.is_some_and(|v| v < 4.0) && load_after.is_some_and(|v| v < 4.0);
        times.push(inference_ms);
        let row = Row {
            id: clip.id,
            engine: "voicetypr-speech",
            model: "parakeet-tdt-0.6b-v3-f16",
            model_sha256: MODEL_SHA256,
            backend: args[1].clone(),
            decoder: args[2].clone(),
            threads,
            file: clip.file.clone(),
            lang: clip.lang.clone(),
            rep: 1,
            status: "OK",
            tokens,
            text,
            audio_ms: samples.len() as f64 / 16.0,
            audio_sha256,
            audio_seconds: samples.len() as f64 / 16000.0,
            wall_ms: wall_start.elapsed().as_secs_f64() * 1000.0,
            processing_ms: inference_ms,
            inference_ms,
            load_before,
            load_after,
        };
        serde_json::to_writer(&mut output, &row).map_err(|_| "OUTPUT_WRITE")?;
        output.write_all(b"\n").map_err(|_| "OUTPUT_WRITE")?;
        output.flush().map_err(|_| "OUTPUT_WRITE")?;
    }
    let first_ms = times[0];
    let warm_median_ms = if times.len() > 1 {
        let mut warm = times[1..].to_vec();
        warm.sort_by(f64::total_cmp);
        Some(median(&warm))
    } else {
        None
    };
    times.sort_by(f64::total_cmp);
    let median_ms = median(&times);
    let p95_ms = times[((times.len() as f64 * 0.95).ceil() as usize - 1).min(times.len() - 1)];
    println!(
        "{}",
        serde_json::json!({
            "status": "OK", "clips": clips.len(), "backend": args[1], "decoder": args[2],
            "threads": threads, "load_ms": load_ms, "first_inference_ms": first_ms,
            "verification_ms": verification_ms, "native_load_ms": native_load_ms,
            "median_ms": median_ms, "p95_ms": p95_ms, "peak_rss_bytes": peak_rss_bytes(),
            "warm_median_ms": warm_median_ms, "load_endpoints_below_four": timing_valid
        })
    );
    Ok(())
}

fn main() {
    std::panic::set_hook(Box::new(|_| eprintln!("SPIKE_PANIC")));
    match std::panic::catch_unwind(run) {
        Ok(Ok(())) => {}
        Ok(Err(code)) => {
            eprintln!("{code}");
            std::process::exit(1);
        }
        Err(_) => std::process::exit(2),
    }
}
