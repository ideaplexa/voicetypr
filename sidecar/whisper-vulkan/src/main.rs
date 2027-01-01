mod decode;
mod gaps;
mod recover;

use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Instant;

use rubato::{audioadapter_buffers::direct::InterleavedSlice, Fft, FixedSync, Resampler};
use serde::{Deserialize, Serialize};
use whisper_rs::{
    convert_integer_to_float_audio, convert_stereo_to_mono_audio, get_lang_str, FullParams,
    SamplingStrategy, WhisperContext, WhisperContextParameters,
};

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Request {
    Health {
        id: u64,
    },
    Probe {
        id: u64,
        model_path: String,
    },
    Transcribe {
        id: u64,
        model_path: String,
        audio_path: String,
        language: Option<String>,
        translate: bool,
        initial_prompt: Option<String>,
    },
    Shutdown {
        id: u64,
    },
    /// Stop the transcription with this id. It is read while that request runs,
    /// answered by that request's own `cancelled` error, and ignored for any
    /// other id.
    Cancel {
        id: u64,
    },
}

/// The id a cancel names; 0 is never a request id.
const NO_CANCEL: u64 = 0;

#[derive(Debug, Serialize)]
struct Segment {
    start: f64,
    end: f64,
    text: String,
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Response<'a> {
    Health {
        id: u64,
        ok: bool,
        backend: &'a str,
    },
    Probe {
        id: u64,
        ok: bool,
        backend: &'a str,
        load_time_ms: u64,
        probe_encode_ms: u64,
    },
    Transcription {
        id: u64,
        ok: bool,
        backend: &'a str,
        text: String,
        transcript_language: Option<String>,
        segments: Vec<Segment>,
        audio_duration_ms: u64,
        processing_duration_ms: u64,
    },
    Shutdown {
        id: u64,
        ok: bool,
        backend: &'a str,
    },
    Error {
        id: u64,
        ok: bool,
        code: &'a str,
        message: String,
    },
}

struct CachedContext {
    model_path: String,
    /// Reusable decode state for the single-threaded request loop. Loading
    /// fills it; only a failed or stopped decode leaves it empty. Declared
    /// before `context` so it drops before the underlying `WhisperContext`.
    state: Option<whisper_rs::WhisperState>,
    context: WhisperContext,
}

struct TranscriptionOutput {
    text: String,
    transcript_language: Option<String>,
    segments: Vec<Segment>,
    audio_duration_ms: u64,
}

/// Maximum acceptable warm dummy encode duration (ms) for a GPU to qualify
/// as suitable for Vulkan acceleration. Fast dGPUs and capable iGPUs finish
/// well under 1s; broken or slow adapters take several seconds or hang.
const PROBE_MAX_ENCODE_MS: u64 = 4_000;

/// Abort timeout for pass 1 of the probe (allows initial Vulkan shader/pipeline
/// compilation without falsely timing out a capable GPU).
const PROBE_COLD_PASS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(25);

/// Abort timeout for pass 2 (steady-state warm pass) when pass 1 exceeded
/// `PROBE_MAX_ENCODE_MS`.
const PROBE_WARM_PASS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Length of the 16 kHz mono dummy buffer used for the warm probe encode (1.0s).
const PROBE_AUDIO_SAMPLES: usize = 16_000;

/// Explicit CI-only opt-in for running CPU-only Haswell SDE instruction checks
/// against the compiled sidecar binary on a GPU-less Windows runner. Production
/// spawns strip this variable and always fail closed.
const TEST_CPU_FALLBACK_ENV: &str = "VOICETYPR_SIDECAR_TEST_CPU_FALLBACK";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeviceSelection {
    VulkanDevice(usize),
    TestCpuFallback,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ContextError {
    code: &'static str,
    message: String,
}

impl ContextError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

fn main() {
    // Select and pin the Vulkan device BEFORE spawning `read_requests` so
    // process environment changes happen strictly single-threaded and any
    // untrusted inherited `GGML_VK_VISIBLE_DEVICES` is stripped first.
    let device_selection = prepare_vulkan_device_selection();
    let cancel = Arc::new(AtomicU64::new(NO_CANCEL));
    let requests = read_requests(io::BufReader::new(io::stdin()), cancel.clone());
    let mut cache: Option<CachedContext> = None;
    serve(
        requests,
        &cancel,
        &mut io::stdout(),
        |request, cancelled| handle_request(request, &mut cache, &device_selection, cancelled),
    );
}

/// One parsed stdin line, or the error to answer it with.
type Incoming = Result<Request, Response<'static>>;

/// Reads stdin on its own thread so a cancel lands while a transcription runs.
/// A cancel only records its id; every other line queues for `serve` in order.
fn read_requests(
    input: impl BufRead + Send + 'static,
    cancel: Arc<AtomicU64>,
) -> mpsc::Receiver<Incoming> {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        for line_result in input.lines() {
            let incoming = match line_result {
                Ok(line) if line.trim().is_empty() => continue,
                Ok(line) => serde_json::from_str::<Request>(&line).map_err(|err| Response::Error {
                    id: 0,
                    ok: false,
                    code: "invalid_request",
                    message: format!("invalid JSON request: {err}"),
                }),
                Err(err) => Err(Response::Error {
                    id: 0,
                    ok: false,
                    code: "stdin_read_failed",
                    message: err.to_string(),
                }),
            };
            let stop = matches!(
                incoming,
                Err(Response::Error {
                    code: "stdin_read_failed",
                    ..
                })
            );
            if let Ok(Request::Cancel { id }) = incoming {
                cancel.store(id, Ordering::SeqCst);
                continue;
            }
            if send.send(incoming).is_err() || stop {
                break;
            }
        }
    });
    receive
}

/// Answers each request in order. A transcription is stopped by a cancel for its
/// id, including one that arrived before it started.
fn serve(
    requests: mpsc::Receiver<Incoming>,
    cancel: &Arc<AtomicU64>,
    output: &mut impl Write,
    mut handle: impl FnMut(Request, Cancelled) -> Response<'static>,
) {
    for incoming in requests {
        let (response, stop) = match incoming {
            Err(error) => {
                let stop = matches!(
                    error,
                    Response::Error {
                        code: "stdin_read_failed",
                        ..
                    }
                );
                (error, stop)
            }
            Ok(request) => {
                let should_shutdown = matches!(request, Request::Shutdown { .. });
                let response = match request {
                    Request::Transcribe { id, .. } if cancel.load(Ordering::SeqCst) == id => {
                        cancelled_response(id)
                    }
                    request => {
                        let id = request.id();
                        let cancel = cancel.clone();
                        handle(
                            request,
                            Cancelled(Arc::new(move || cancel.load(Ordering::SeqCst) == id)),
                        )
                    }
                };
                (response, should_shutdown)
            }
        };
        if write_response(output, &response).is_err() || stop {
            break;
        }
    }
}

/// True once a cancel names the running request.
#[derive(Clone)]
struct Cancelled(Arc<dyn Fn() -> bool + Send + Sync>);

impl Cancelled {
    fn get(&self) -> bool {
        (self.0)()
    }
}

fn cancelled_response(id: u64) -> Response<'static> {
    Response::Error {
        id,
        ok: false,
        code: "cancelled",
        message: "transcription cancelled".to_string(),
    }
}

impl Request {
    fn id(&self) -> u64 {
        match self {
            Self::Health { id }
            | Self::Probe { id, .. }
            | Self::Transcribe { id, .. }
            | Self::Shutdown { id }
            | Self::Cancel { id } => *id,
        }
    }
}

fn handle_request(
    request: Request,
    cache: &mut Option<CachedContext>,
    device_selection: &Result<DeviceSelection, ContextError>,
    cancelled: Cancelled,
) -> Response<'static> {
    match request {
        Request::Health { id } => Response::Health {
            id,
            ok: true,
            backend: "vulkan",
        },
        Request::Probe { id, model_path } => {
            let started = Instant::now();
            match ensure_context(cache, &model_path, device_selection, "probe_failed") {
                Ok(ctx) => {
                    let load_time_ms = elapsed_millis_u64(started);
                    match run_probe_encode(ctx) {
                        Ok(probe_encode_ms) => Response::Probe {
                            id,
                            ok: true,
                            backend: "vulkan",
                            load_time_ms,
                            probe_encode_ms,
                        },
                        Err(err) => {
                            // Do not keep an unsuitable GPU context resident in VRAM.
                            cache.take();
                            Response::Error {
                                id,
                                ok: false,
                                code: err.code,
                                message: err.message,
                            }
                        }
                    }
                }
                Err(err) => Response::Error {
                    id,
                    ok: false,
                    code: err.code,
                    message: err.message,
                },
            }
        }
        Request::Transcribe {
            id,
            model_path,
            audio_path,
            language,
            translate,
            initial_prompt,
        } => {
            let started = Instant::now();
            if cancelled.get() {
                return cancelled_response(id);
            }
            match ensure_context(cache, &model_path, device_selection, "context_failed") {
                Err(err) => Response::Error {
                    id,
                    ok: false,
                    code: err.code,
                    message: err.message,
                },
                Ok(_) if cancelled.get() => cancelled_response(id),
                Ok(ctx) => match transcribe_with_context(
                    ctx,
                    Path::new(&audio_path),
                    language.as_deref(),
                    translate,
                    initial_prompt.as_deref(),
                    cancelled.clone(),
                    started,
                ) {
                    Ok(output) => Response::Transcription {
                        id,
                        ok: true,
                        backend: "vulkan",
                        text: output.text,
                        transcript_language: output.transcript_language,
                        segments: output.segments,
                        audio_duration_ms: output.audio_duration_ms,
                        processing_duration_ms: elapsed_millis_u64(started),
                    },
                    Err(_) if cancelled.get() => cancelled_response(id),
                    Err(message) => Response::Error {
                        id,
                        ok: false,
                        code: "transcription_failed",
                        message,
                    },
                },
            }
        }
        Request::Shutdown { id } => Response::Shutdown {
            id,
            ok: true,
            backend: "vulkan",
        },
        // Cancels never reach here: the reader records them.
        Request::Cancel { id } => cancelled_response(id),
    }
}

/// Reads the backend choice from whisper.cpp's log, its only report of a silent
/// CPU fallback. All three lines come from `whisper_backend_init_gpu`, which runs
/// in `whisper_init_state`; loading the weights alone never logs them.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct VulkanBackendLogObserver {
    saw_using_vulkan: bool,
    saw_no_gpu: bool,
    saw_init_failed: bool,
}

impl VulkanBackendLogObserver {
    fn observe(&mut self, line: &str) {
        let lower = line.to_ascii_lowercase();
        if lower.contains("no gpu found") {
            self.saw_no_gpu = true;
        }
        if lower.contains("failed to initialize") && lower.contains("vulkan") {
            self.saw_init_failed = true;
        }
        if lower.contains("using vulkan") && lower.contains("backend") {
            self.saw_using_vulkan = true;
        }
    }

    fn saw_fallback(&self) -> bool {
        self.saw_no_gpu || self.saw_init_failed
    }

    fn is_confirmed(&self) -> bool {
        self.saw_using_vulkan && !self.saw_fallback()
    }

    fn rejection_reason(&self) -> &'static str {
        if self.saw_init_failed {
            "Vulkan backend failed to initialize; whisper.cpp fell back to CPU"
        } else if self.saw_no_gpu {
            "whisper.cpp found no usable Vulkan GPU backend and fell back to CPU"
        } else {
            "Vulkan backend initialization was not confirmed during Whisper context load"
        }
    }
}

unsafe extern "C" fn whisper_log_observer_callback(
    _level: whisper_rs::whisper_rs_sys::ggml_log_level,
    text: *const std::ffi::c_char,
    user_data: *mut std::ffi::c_void,
) {
    if text.is_null() {
        return;
    }
    // SAFETY: whisper.cpp passes NUL-terminated log strings and the live
    // `VulkanBackendLogObserver` pointer installed by `WhisperLogObserverGuard`.
    let message = unsafe { std::ffi::CStr::from_ptr(text) }.to_string_lossy();
    if !user_data.is_null() {
        let observer = unsafe { &mut *user_data.cast::<VulkanBackendLogObserver>() };
        observer.observe(&message);
    }
    // Never forward raw whisper.cpp load messages (which include model paths) to stderr;
    // backend initialization status is returned via structured JSON errors.
}

struct WhisperLogObserverGuard;

impl WhisperLogObserverGuard {
    fn install(observer: &mut VulkanBackendLogObserver) -> Self {
        // `whisper_log_set` also calls `ggml_log_set`, so this one call covers
        // ggml's own messages too.
        // SAFETY: `observer` outlives this guard, and `Drop` clears both
        // whisper.cpp and ggml log callbacks before `observer` can be dropped.
        unsafe {
            whisper_rs::set_log_callback(
                Some(whisper_log_observer_callback),
                std::ptr::from_mut(observer).cast(),
            );
        }
        Self
    }
}

impl Drop for WhisperLogObserverGuard {
    fn drop(&mut self) {
        // SAFETY: passing `None` restores default stderr callbacks in both
        // whisper.cpp and ggml so neither retains the stack observer pointer.
        unsafe {
            whisper_rs::set_log_callback(None, std::ptr::null_mut());
            whisper_rs::whisper_rs_sys::ggml_log_set(None, std::ptr::null_mut());
        }
    }
}

/// Loads the weights, then creates the decode state. whisper.cpp picks and
/// initializes its backend only in the second step.
fn load_context_and_state(
    model_path: &str,
    params: WhisperContextParameters,
) -> Result<(WhisperContext, whisper_rs::WhisperState), String> {
    let context = WhisperContext::new_with_params(model_path, params)
        .map_err(|err| format!("failed to load Vulkan Whisper context: {err}"))?;
    let state = context
        .create_state()
        .map_err(|err| format!("failed to create Vulkan Whisper state: {err}"))?;
    Ok((context, state))
}

/// Accepts a load only when `observer` confirmed Vulkan (`None`: CI CPU mode).
/// A CPU fallback is `gpu_unsuitable`, which the host treats as permanent for the
/// session; any other failure, such as running out of GPU memory, keeps the
/// retryable `load_error_code`. A rejected load is dropped, freeing its memory.
fn qualify_load<T>(
    loaded: Result<T, String>,
    observer: Option<&VulkanBackendLogObserver>,
    load_error_code: &'static str,
) -> Result<T, ContextError> {
    let unsuitable = |observer: &VulkanBackendLogObserver| {
        ContextError::new("gpu_unsuitable", observer.rejection_reason())
    };
    if let Some(observer) = observer.filter(|observer| observer.saw_fallback()) {
        return Err(unsuitable(observer));
    }
    let loaded = loaded.map_err(|message| ContextError::new(load_error_code, message))?;
    match observer {
        Some(observer) if !observer.is_confirmed() => Err(unsuitable(observer)),
        _ => Ok(loaded),
    }
}

fn ensure_context<'a>(
    cache: &'a mut Option<CachedContext>,
    model_path: &str,
    device_selection: &Result<DeviceSelection, ContextError>,
    load_error_code: &'static str,
) -> Result<&'a mut CachedContext, ContextError> {
    // Fail closed: never initialize ggml Vulkan if device selection failed or
    // found no suitable discrete/integrated GPU.
    let selection = match device_selection {
        Ok(selection) => *selection,
        Err(err) => return Err(err.clone()),
    };

    if decode::needs_load(cache, |cached| cached.model_path == model_path) {
        let mut params = WhisperContextParameters::default();
        let use_gpu = matches!(selection, DeviceSelection::VulkanDevice(_));
        params.use_gpu(use_gpu);

        let mut observer = VulkanBackendLogObserver::default();
        let loaded = {
            let _guard = use_gpu.then(|| WhisperLogObserverGuard::install(&mut observer));
            load_context_and_state(model_path, params)
        };
        let (context, state) = qualify_load(loaded, use_gpu.then_some(&observer), load_error_code)?;

        cache.replace(CachedContext {
            model_path: model_path.to_string(),
            state: Some(state),
            context,
        });
    }

    cache.as_mut().ok_or_else(|| {
        ContextError::new(load_error_code, "Vulkan context cache was not initialized")
    })
}

fn is_test_cpu_fallback_requested(
    fallback_env: Option<&str>,
    visible_devices: Option<&str>,
) -> bool {
    fallback_env == Some("1")
        && visible_devices.is_some_and(|v| !v.is_empty() && v.trim().is_empty())
}

fn encode_env_cstring(value: &str) -> Result<std::ffi::CString, std::ffi::NulError> {
    std::ffi::CString::new(value)
}

#[cfg(target_os = "windows")]
extern "C" {
    fn _putenv_s(
        varname: *const std::ffi::c_char,
        value_string: *const std::ffi::c_char,
    ) -> std::ffi::c_int;
}

/// Updates both Rust's process environment (`std::env` / Win32) and the MSVC
/// CRT `_environ` table read by C++ `std::getenv` in `ggml-vulkan.cpp`.
///
/// SAFETY: must be called strictly single-threaded before `read_requests()`
/// spawns any threads and before ggml initializes.
unsafe fn sync_process_env_var(name: &str, value: Option<&str>) -> Result<(), String> {
    let cname = encode_env_cstring(name).map_err(|err| format!("invalid env name: {err}"))?;
    let cvalue = encode_env_cstring(value.unwrap_or(""))
        .map_err(|err| format!("invalid env value: {err}"))?;
    match value {
        Some(val) => std::env::set_var(name, val),
        None => std::env::remove_var(name),
    }
    #[cfg(target_os = "windows")]
    {
        let rc = _putenv_s(cname.as_ptr(), cvalue.as_ptr());
        if rc != 0 {
            return Err(format!("_putenv_s({name}) failed with error {rc}"));
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (cname, cvalue);
    }
    Ok(())
}

/// Fail-closed validation of Vulkan device enumeration. Any enumeration error
/// or empty/Other-only result becomes a structured `no_suitable_gpu` error so
/// ggml never falls through to an implicit default/software adapter.
fn validate_device_selection(
    selection: Result<Option<usize>, String>,
) -> Result<DeviceSelection, ContextError> {
    match selection {
        Ok(Some(index)) => Ok(DeviceSelection::VulkanDevice(index)),
        Ok(None) => Err(ContextError::new(
            "no_suitable_gpu",
            "no suitable Vulkan GPU device found",
        )),
        Err(error) => Err(ContextError::new(
            "no_suitable_gpu",
            format!("Vulkan device enumeration failed: {error}"),
        )),
    }
}

/// Evaluate whether a warm dummy encode duration qualifies the GPU as suitable.
fn evaluate_probe_encode(encode_ms: u64) -> Result<u64, ContextError> {
    if encode_ms <= PROBE_MAX_ENCODE_MS {
        Ok(encode_ms)
    } else {
        Err(ContextError::new(
            "gpu_unsuitable",
            format!(
                "Vulkan warm encode took {encode_ms}ms (limit {PROBE_MAX_ENCODE_MS}ms); GPU is too slow or unsuitable"
            ),
        ))
    }
}

fn build_probe_audio() -> Vec<f32> {
    let mut audio = Vec::with_capacity(PROBE_AUDIO_SAMPLES);
    for i in 0..PROBE_AUDIO_SAMPLES {
        let t = i as f32 / 16_000.0;
        audio.push((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.01);
    }
    audio
}

fn run_single_probe_pass(
    state: &mut whisper_rs::WhisperState,
    audio: &[f32],
    threads: i32,
    timeout: std::time::Duration,
) -> Result<u64, ContextError> {
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_language(Some("en"));
    params.set_translate(false);
    params.set_n_threads(threads);
    params.set_single_segment(true);
    params.set_max_tokens(1);
    params.set_no_context(true);
    params.set_temperature(0.0);
    params.set_temperature_inc(0.0);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params.set_suppress_blank(true);

    let started = Instant::now();
    let deadline = started + timeout;
    let outcome = full_with_cancel(state, params, audio, move || Instant::now() >= deadline);
    let elapsed_ms = elapsed_millis_u64(started);

    if Instant::now() >= deadline {
        return Err(ContextError::new(
            "gpu_unsuitable",
            format!("Vulkan warm encode timed out after {elapsed_ms}ms"),
        ));
    }

    outcome.map_err(|err| {
        ContextError::new(
            "gpu_unsuitable",
            format!("Vulkan warm encode failed: {err}"),
        )
    })?;

    Ok(elapsed_ms)
}

/// Run a small bounded warm dummy encode after loading the Whisper context to
/// prove actual Vulkan GPU compute works and meets our speed threshold.
fn run_probe_encode(cached: &mut CachedContext) -> Result<u64, ContextError> {
    let hw = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let threads = std::cmp::max(1, hw.saturating_sub(1)) as i32;
    let audio = build_probe_audio();

    let mut state = match cached.state.take() {
        Some(state) => state,
        None => cached.context.create_state().map_err(|err| {
            ContextError::new(
                "gpu_unsuitable",
                format!("failed to create Vulkan probe Whisper state: {err}"),
            )
        })?,
    };

    // Pass 1 allows cold Vulkan shader/pipeline compilation up to
    // `PROBE_COLD_PASS_TIMEOUT`. If pass 1 already finishes within
    // `PROBE_MAX_ENCODE_MS`, steady-state GPU compute is fast; otherwise run
    // one warm pass bounded by `PROBE_WARM_PASS_TIMEOUT` and gate on it.
    let first_ms = run_single_probe_pass(&mut state, &audio, threads, PROBE_COLD_PASS_TIMEOUT)?;
    let measured_ms = if first_ms <= PROBE_MAX_ENCODE_MS {
        first_ms
    } else {
        let warm_ms = run_single_probe_pass(&mut state, &audio, threads, PROBE_WARM_PASS_TIMEOUT)?;
        evaluate_probe_encode(warm_ms)?
    };

    cached.state = Some(state);
    Ok(measured_ms)
}

/// Strip any untrusted inherited `GGML_VK_VISIBLE_DEVICES`, enumerate Vulkan
/// devices, and pin `GGML_VK_VISIBLE_DEVICES` strictly to our validated GPU
/// selection before spawning any background threads or initializing ggml.
fn prepare_vulkan_device_selection() -> Result<DeviceSelection, ContextError> {
    let fallback_env = std::env::var(TEST_CPU_FALLBACK_ENV).ok();
    let visible_env = std::env::var("GGML_VK_VISIBLE_DEVICES").ok();
    if is_test_cpu_fallback_requested(fallback_env.as_deref(), visible_env.as_deref()) {
        eprintln!(
            "CI test CPU fallback enabled via {TEST_CPU_FALLBACK_ENV}=1; skipping Vulkan device selection"
        );
        return Ok(DeviceSelection::TestCpuFallback);
    }

    // SAFETY: called from `main()` before `read_requests()` spawns any threads
    // and before ggml initializes.
    if let Err(error) = unsafe { sync_process_env_var("GGML_VK_VISIBLE_DEVICES", None) } {
        return Err(ContextError::new("no_suitable_gpu", error));
    }

    match select_preferred_vulkan_device() {
        Ok(Some((index, descriptor))) => {
            let value = index.to_string();
            // SAFETY: still strictly single-threaded before `read_requests()`.
            if let Err(error) =
                unsafe { sync_process_env_var("GGML_VK_VISIBLE_DEVICES", Some(&value)) }
            {
                return Err(ContextError::new("no_suitable_gpu", error));
            }
            eprintln!(
                "Selected Vulkan device {} ({}, vendor=0x{:04X}, type={}); set GGML_VK_VISIBLE_DEVICES={}",
                index,
                descriptor.device_name,
                descriptor.vendor_id,
                vulkan_device_select::device_type_label(descriptor.device_type),
                index
            );
            Ok(DeviceSelection::VulkanDevice(index))
        }
        Ok(None) => {
            eprintln!("No suitable Vulkan physical GPU devices found; refusing GPU init");
            validate_device_selection(Ok(None))
        }
        Err(error) => {
            eprintln!("Vulkan device enumeration failed; refusing GPU init: {error}");
            validate_device_selection(Err(error))
        }
    }
}

fn select_preferred_vulkan_device(
) -> Result<Option<(usize, vulkan_device_select::VulkanDeviceDescriptor)>, String> {
    use ash::vk;
    use vulkan_device_select::{VulkanDeviceDescriptor, VulkanDeviceType};

    let entry = unsafe { ash::Entry::load() }
        .map_err(|err| format!("failed to load Vulkan entry: {err}"))?;
    let app_info = vk::ApplicationInfo::default().api_version(vk::make_api_version(0, 1, 0, 0));
    let create_info = vk::InstanceCreateInfo::default().application_info(&app_info);
    let instance = unsafe { entry.create_instance(&create_info, None) }
        .map_err(|err| format!("failed to create Vulkan instance for device selection: {err}"))?;

    let result = (|| -> Result<Option<(usize, VulkanDeviceDescriptor)>, String> {
        let physical_devices = unsafe { instance.enumerate_physical_devices() }
            .map_err(|err| format!("failed to enumerate Vulkan physical devices: {err}"))?;
        if physical_devices.is_empty() {
            return Ok(None);
        }

        let mut descriptors = Vec::with_capacity(physical_devices.len());
        for (index, device) in physical_devices.into_iter().enumerate() {
            let properties = unsafe { instance.get_physical_device_properties(device) };
            let memory = unsafe { instance.get_physical_device_memory_properties(device) };
            let device_type = match properties.device_type {
                vk::PhysicalDeviceType::DISCRETE_GPU => VulkanDeviceType::Discrete,
                vk::PhysicalDeviceType::INTEGRATED_GPU => VulkanDeviceType::Integrated,
                _ => VulkanDeviceType::Other,
            };
            let device_local_heap_bytes = memory
                .memory_heaps
                .iter()
                .filter(|heap| heap.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL))
                .map(|heap| heap.size)
                .max()
                .unwrap_or(0);
            let device_name = unsafe { std::ffi::CStr::from_ptr(properties.device_name.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            descriptors.push(VulkanDeviceDescriptor {
                index,
                vendor_id: properties.vendor_id,
                device_type,
                device_local_heap_bytes,
                device_name,
            });
        }

        let Some(index) = vulkan_device_select::select_preferred_device_index(&descriptors) else {
            return Ok(None);
        };
        let chosen = descriptors
            .into_iter()
            .find(|d| d.index == index)
            .ok_or_else(|| {
                "preferred Vulkan device index missing from descriptor list".to_string()
            })?;
        Ok(Some((index, chosen)))
    })();

    unsafe {
        instance.destroy_instance(None);
    }

    result
}

fn sanitize_initial_prompt(initial_prompt: Option<&str>) -> String {
    let mut prompt = initial_prompt.unwrap_or("").to_string();
    prompt.retain(|ch| ch != '\0');
    prompt
}

fn segment_timestamp_seconds(timestamp_centiseconds: i64) -> f64 {
    timestamp_centiseconds as f64 / 100.0
}

fn resolve_transcript_language(
    language: Option<&str>,
    translate: bool,
    state: &whisper_rs::WhisperState,
    threads: usize,
) -> Option<String> {
    if translate {
        return Some("en".to_string());
    }

    match language {
        Some(lang) if lang != "auto" => Some(lang.to_string()),
        _ => state
            .lang_detect(0, threads)
            .ok()
            .and_then(|(lang_id, _)| get_lang_str(lang_id).map(str::to_string)),
    }
}

fn transcribe_with_context(
    cached: &mut CachedContext,
    audio_path: &Path,
    language: Option<&str>,
    translate: bool,
    initial_prompt: Option<&str>,
    cancelled: Cancelled,
    started: Instant,
) -> Result<TranscriptionOutput, String> {
    let audio = load_audio_16khz_mono(audio_path)?;
    let audio_duration_ms = ((audio.len() as f32 / 16_000.0) * 1_000.0) as u64;
    let duration_seconds = audio.len() as f32 / 16_000.0;
    if duration_seconds < 0.5 {
        return Err("Recording too short".to_string());
    }

    let mut params = decode::params();
    // Leave audio_ctx unset: whisper.cpp uses the model's full context.
    // Explicit overrides are routed to the in-process decoder by the host.

    let final_language = match language {
        Some("auto") | None => Some("en"),
        Some(language) => Some(language),
    };
    params.set_language(final_language);
    params.set_translate(translate);

    let hw = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let threads = std::cmp::max(1, hw.saturating_sub(1));
    params.set_n_threads(threads as i32);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params.set_suppress_blank(true);
    // Suppress annotation-like tokens while keeping commas and sentence-ending punctuation.
    params.set_suppress_nst(true);
    params.set_no_speech_thold(0.6);
    params.set_entropy_thold(2.4);
    params.set_logprob_thold(-1.0);

    let prompt = sanitize_initial_prompt(initial_prompt);
    params.set_initial_prompt(&prompt);

    params.set_max_initial_ts(1.0);
    params.set_max_len(0);
    params.set_length_penalty(-1.0);

    let mut state = match cached.state.take() {
        Some(state) => state,
        None => cached
            .context
            .create_state()
            .map_err(|err| format!("failed to create Whisper state: {err}"))?,
    };
    let gap_params = params.clone();
    let main_cancelled = cancelled.clone();
    // If inference fails or is cancelled, `state` is dropped rather than put
    // back so an aborted/corrupted state is never reused on the next request.
    full_with_cancel(&mut state, params, &audio, move || main_cancelled.get())
        .map_err(|err| format!("Whisper inference failed: {err}"))?;

    let transcript_language = resolve_transcript_language(language, translate, &state, threads);

    let (decoded, state) = recover::fill_speech_gaps(
        &cached.context,
        state,
        &gap_params,
        &audio,
        &cancelled,
        started + decode::recovery_time_limit(audio.len()),
    )?;
    cached.state = state;

    let mut text = String::new();
    let mut segments = Vec::with_capacity(decoded.len());
    for segment in decoded {
        text.push_str(&segment.text);
        text.push(' ');
        segments.push(Segment {
            start: segment_timestamp_seconds(segment.start_cs),
            end: segment_timestamp_seconds(segment.end_cs),
            text: segment.text,
        });
    }

    Ok(TranscriptionOutput {
        text: transcript_text::normalize_transcript_spacing_for_language(
            text.trim(),
            transcript_language.as_deref(),
        )
        .into_owned(),
        transcript_language,
        segments,
        audio_duration_ms,
    })
}

fn load_audio_16khz_mono(audio_path: &Path) -> Result<Vec<f32>, String> {
    let mut reader = hound::WavReader::open(audio_path)
        .map_err(|err| format!("failed to open WAV file: {err}"))?;
    let spec = reader.spec();
    if spec.bits_per_sample != 16 || spec.sample_format != hound::SampleFormat::Int {
        return Err(format!(
            "unsupported WAV format: {}-bit {:?}; expected 16-bit PCM",
            spec.bits_per_sample, spec.sample_format
        ));
    }

    let samples_i16: Vec<i16> = reader
        .samples::<i16>()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("failed to read WAV samples: {err}"))?;

    let mut audio = vec![0.0; samples_i16.len()];
    convert_integer_to_float_audio(&samples_i16, &mut audio).map_err(|err| err.to_string())?;

    if spec.channels == 2 {
        let mut mono = vec![0.0; audio.len() / 2];
        convert_stereo_to_mono_audio(&audio, &mut mono).map_err(|err| err.to_string())?;
        audio = mono;
    } else if spec.channels > 2 {
        audio = convert_multichannel_to_mono(&audio, spec.channels as usize)?;
    } else if spec.channels != 1 {
        return Err(format!("invalid channel count: {}", spec.channels));
    }

    if spec.sample_rate == 16_000 {
        return Ok(audio);
    }

    resample_to_16khz(&audio, spec.sample_rate)
}

fn convert_multichannel_to_mono(audio: &[f32], channels: usize) -> Result<Vec<f32>, String> {
    if channels == 0 {
        return Err("channel count cannot be zero".to_string());
    }
    if channels == 1 {
        return Ok(audio.to_vec());
    }

    let samples_per_channel = audio.len() / channels;
    let mut mono = Vec::with_capacity(samples_per_channel);
    for frame in audio.chunks_exact(channels) {
        let sum: f32 = frame.iter().copied().sum();
        mono.push(sum / channels as f32);
    }
    Ok(mono)
}

fn resample_to_16khz(audio: &[f32], sample_rate: u32) -> Result<Vec<f32>, String> {
    if audio.is_empty() {
        return Ok(Vec::new());
    }

    let input_frames = audio.len();
    let input = InterleavedSlice::new(audio, 1, input_frames)
        .map_err(|err| format!("failed to adapt resampler input: {err}"))?;

    let mut resampler = Fft::<f32>::new(sample_rate as usize, 16_000, 1024, 2, 1, FixedSync::Both)
        .map_err(|err| format!("failed to create resampler: {err}"))?;

    let output_capacity = resampler.process_all_needed_output_len(input_frames);
    let mut output = vec![0.0; output_capacity];
    let mut output_adapter = InterleavedSlice::new_mut(&mut output, 1, output_capacity)
        .map_err(|err| format!("failed to adapt resampler output: {err}"))?;

    let (_, output_frames) = resampler
        .process_all_into_buffer(&input, &mut output_adapter, input_frames, None)
        .map_err(|err| format!("resampling failed: {err}"))?;
    output.truncate(output_frames);

    Ok(output)
}

fn elapsed_millis_u64(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

unsafe extern "C" fn whisper_abort_callback<F: Fn() -> bool>(
    user_data: *mut std::ffi::c_void,
) -> bool {
    // SAFETY: full_with_cancel passes a live F, not a boxed trait object's address.
    let should_cancel = unsafe { &*user_data.cast::<F>() };
    should_cancel()
}

/// The host app's pattern (src-tauri whisper/transcriber.rs): whisper-rs 0.16.0's
/// safe helper casts its boxed closure to the wrong type.
fn full_with_cancel<F: Fn() -> bool + 'static>(
    state: &mut whisper_rs::WhisperState,
    mut params: FullParams<'_, '_>,
    audio: &[f32],
    should_cancel: F,
) -> Result<(), whisper_rs::WhisperError> {
    // SAFETY: this concrete F stays alive and unmoved until synchronous full()
    // returns. whisper.cpp polls on the calling thread and does not retain the
    // callback beyond full().
    unsafe {
        params.set_abort_callback(Some(whisper_abort_callback::<F>));
        params.set_abort_callback_user_data(std::ptr::from_ref(&should_cancel).cast_mut().cast());
    }
    state.full(params, audio)
}

fn write_response(output: &mut impl Write, response: &Response<'_>) -> io::Result<()> {
    serde_json::to_writer(&mut *output, response)?;
    output.write_all(b"\n")?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::{
        cancelled_response, encode_env_cstring, ensure_context, evaluate_probe_encode,
        handle_request, is_test_cpu_fallback_requested, qualify_load, read_requests,
        sanitize_initial_prompt, serve, validate_device_selection, Cancelled, ContextError,
        DeviceSelection, Request, Response, Segment, VulkanBackendLogObserver, NO_CANCEL,
        PROBE_MAX_ENCODE_MS,
    };
    use std::sync::atomic::AtomicU64;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn timing_responses_serialize_as_json_numbers() {
        let probe = serde_json::to_string(&Response::Probe {
            id: 7,
            ok: true,
            backend: "vulkan",
            load_time_ms: 123,
            probe_encode_ms: 45,
        })
        .expect("probe response should serialize");
        assert_eq!(
            probe,
            r#"{"type":"probe","id":7,"ok":true,"backend":"vulkan","load_time_ms":123,"probe_encode_ms":45}"#
        );

        let transcription = serde_json::to_string(&Response::Transcription {
            id: 8,
            ok: true,
            backend: "vulkan",
            text: "hello".to_string(),
            transcript_language: Some("en".to_string()),
            segments: vec![Segment {
                start: 0.0,
                end: 1.2,
                text: "hello".to_string(),
            }],
            audio_duration_ms: 1200,
            processing_duration_ms: 456,
        })
        .expect("transcription response should serialize");
        assert_eq!(
            transcription,
            r#"{"type":"transcription","id":8,"ok":true,"backend":"vulkan","text":"hello","transcript_language":"en","segments":[{"start":0.0,"end":1.2,"text":"hello"}],"audio_duration_ms":1200,"processing_duration_ms":456}"#
        );
    }

    #[test]
    fn transcribe_request_roundtrips_initial_prompt() {
        let original = Request::Transcribe {
            id: 9,
            model_path: "/models/whisper.bin".to_string(),
            audio_path: "/tmp/audio.wav".to_string(),
            language: Some("en".to_string()),
            translate: false,
            initial_prompt: Some("Voicetypr".to_string()),
        };

        let json = serde_json::to_string(&original).expect("request should serialize");
        let roundtripped: Request =
            serde_json::from_str(&json).expect("request should deserialize");

        match roundtripped {
            Request::Transcribe {
                id,
                model_path,
                audio_path,
                language,
                translate,
                initial_prompt,
            } => {
                assert_eq!(id, 9);
                assert_eq!(model_path, "/models/whisper.bin");
                assert_eq!(audio_path, "/tmp/audio.wav");
                assert_eq!(language.as_deref(), Some("en"));
                assert!(!translate);
                assert_eq!(initial_prompt.as_deref(), Some("Voicetypr"));
            }
            _ => panic!("expected transcribe request"),
        }
    }

    /// A transcription that runs until cancelled, polling like whisper.cpp's
    /// abort callback, so the test measures the protocol, not a model.
    fn serve_fake(input: std::io::PipeReader) -> std::sync::mpsc::Receiver<(String, Instant)> {
        let (lines, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            struct Lines(std::sync::mpsc::Sender<(String, Instant)>, Vec<u8>);
            impl std::io::Write for Lines {
                fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                    self.1.extend_from_slice(buf);
                    while let Some(end) = self.1.iter().position(|&b| b == b'\n') {
                        let line: Vec<u8> = self.1.drain(..=end).collect();
                        let _ = self.0.send((
                            String::from_utf8_lossy(&line).trim().to_string(),
                            Instant::now(),
                        ));
                    }
                    Ok(buf.len())
                }
                fn flush(&mut self) -> std::io::Result<()> {
                    Ok(())
                }
            }
            let cancel = Arc::new(AtomicU64::new(NO_CANCEL));
            let requests = read_requests(std::io::BufReader::new(input), cancel.clone());
            serve(
                requests,
                &cancel,
                &mut Lines(lines, Vec::new()),
                |request, cancelled| match request {
                    Request::Transcribe { id, .. } => {
                        let started = Instant::now();
                        while !cancelled.get() {
                            if started.elapsed() > Duration::from_secs(10) {
                                return Response::Error {
                                    id,
                                    ok: false,
                                    code: "transcription_failed",
                                    message: "never cancelled".into(),
                                };
                            }
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        cancelled_response(id)
                    }
                    request => Response::Health {
                        id: request.id(),
                        ok: true,
                        backend: "vulkan",
                    },
                },
            );
        });
        received
    }

    fn send(writer: &mut std::io::PipeWriter, line: &str) -> Instant {
        use std::io::Write;
        writer.write_all(line.as_bytes()).unwrap();
        writer.write_all(b"\n").unwrap();
        writer.flush().unwrap();
        Instant::now()
    }

    const TRANSCRIBE_7: &str = r#"{"type":"transcribe","id":7,"model_path":"m","audio_path":"a","language":null,"translate":false,"initial_prompt":null}"#;

    /// Stated bound: a cancelled transcription answers within 100 ms of the cancel
    /// line, from a fake that polls every millisecond. The native engine adds its
    /// own polling interval on top (whisper.cpp checks between graph computes).
    #[test]
    fn cancel_stops_the_running_transcription_within_bound() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        let responses = serve_fake(reader);
        send(&mut writer, TRANSCRIBE_7);
        std::thread::sleep(Duration::from_millis(50));
        let cancelled_at = send(&mut writer, r#"{"type":"cancel","id":7}"#);
        let (line, at) = responses.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            line,
            r#"{"type":"error","id":7,"ok":false,"code":"cancelled","message":"transcription cancelled"}"#
        );
        let waited = at.duration_since(cancelled_at);
        assert!(
            waited < Duration::from_millis(100),
            "stopped after {waited:?}"
        );

        // The process stays and serves the next request.
        send(&mut writer, r#"{"type":"health","id":8}"#);
        let (line, _) = responses.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(line.contains(r#""id":8"#), "{line}");
    }

    #[test]
    fn cancel_for_another_id_does_not_stop_the_transcription() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        let responses = serve_fake(reader);
        send(&mut writer, TRANSCRIBE_7);
        send(&mut writer, r#"{"type":"cancel","id":6}"#);
        assert!(responses.recv_timeout(Duration::from_millis(200)).is_err());
        send(&mut writer, r#"{"type":"cancel","id":7}"#);
        let (line, _) = responses.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(line.contains(r#""code":"cancelled""#), "{line}");
    }

    #[test]
    fn cancel_before_the_transcription_starts_answers_at_once() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        let responses = serve_fake(reader);
        send(&mut writer, r#"{"type":"cancel","id":7}"#);
        std::thread::sleep(Duration::from_millis(20));
        let sent = send(&mut writer, TRANSCRIBE_7);
        let (line, at) = responses.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(line.contains(r#""code":"cancelled""#), "{line}");
        assert!(at.duration_since(sent) < Duration::from_millis(100));
    }

    #[test]
    fn sanitize_initial_prompt_strips_nul_bytes() {
        assert_eq!(sanitize_initial_prompt(Some("hello\0world")), "helloworld");
        assert_eq!(sanitize_initial_prompt(None), "");
    }

    #[test]
    fn device_selection_fails_closed_on_empty_or_failed_enumeration() {
        assert_eq!(
            validate_device_selection(Ok(Some(1))),
            Ok(DeviceSelection::VulkanDevice(1))
        );

        let empty = validate_device_selection(Ok(None)).unwrap_err();
        assert_eq!(empty.code, "no_suitable_gpu");

        let failed = validate_device_selection(Err("vkCreateInstance failed".into())).unwrap_err();
        assert_eq!(failed.code, "no_suitable_gpu");

        // Probe and Transcribe both refuse over structured JSON protocol
        // without initializing ggml when selection failed.
        let mut cache = None;
        let refused: Result<DeviceSelection, ContextError> = Err(empty);
        let probe_reply = handle_request(
            Request::Probe {
                id: 1,
                model_path: "/nonexistent/model.bin".into(),
            },
            &mut cache,
            &refused,
            Cancelled(Arc::new(|| false)),
        );
        assert!(matches!(
            probe_reply,
            Response::Error {
                id: 1,
                ok: false,
                code: "no_suitable_gpu",
                ..
            }
        ));
    }

    #[test]
    fn test_cpu_fallback_requires_explicit_ci_env_and_blank_visible_devices() {
        assert!(!is_test_cpu_fallback_requested(None, None));
        assert!(!is_test_cpu_fallback_requested(None, Some(" ")));
        assert!(!is_test_cpu_fallback_requested(Some("1"), None));
        assert!(!is_test_cpu_fallback_requested(Some("1"), Some("")));
        assert!(!is_test_cpu_fallback_requested(Some("1"), Some("0")));
        assert!(!is_test_cpu_fallback_requested(Some("0"), Some(" ")));
        assert!(is_test_cpu_fallback_requested(Some("1"), Some(" ")));
    }

    #[test]
    fn env_cstring_encoding_handles_set_unset_and_rejects_nul_bytes() {
        assert_eq!(encode_env_cstring("0").unwrap().to_bytes(), b"0");
        assert_eq!(encode_env_cstring("").unwrap().to_bytes(), b"");
        assert!(encode_env_cstring("bad\0val").is_err());
    }

    fn observed(lines: &[&str]) -> VulkanBackendLogObserver {
        let mut observer = VulkanBackendLogObserver::default();
        for line in lines {
            observer.observe(line);
        }
        observer
    }

    /// whisper.cpp 1.8.3 lines from `whisper_init_from_file_with_params_no_state`.
    const WEIGHT_LOAD_LOG: &[&str] = &[
        "whisper_init_from_file_with_params_no_state: loading model from 'C:\\models\\ggml-large-v3-turbo-q8_0.bin'\n",
        "whisper_init_with_params_no_state: use gpu    = 1\n",
        "whisper_init_with_params_no_state: gpu_device = 0\n",
        "whisper_init_with_params_no_state: devices    = 2\n",
        "whisper_init_with_params_no_state: backends   = 2\n",
        "ggml_vulkan: Found 1 Vulkan devices:\n",
        "whisper_model_load:      Vulkan0 total size =   873.55 MB\n",
        "whisper_model_load: model size    =  873.55 MB\n",
    ];

    #[test]
    fn weight_load_log_alone_never_confirms_vulkan() {
        let observer = observed(WEIGHT_LOAD_LOG);
        assert_eq!(observer, VulkanBackendLogObserver::default());
        assert!(!observer.is_confirmed());
    }

    #[test]
    fn state_init_log_decides_the_backend() {
        let with_state = |lines: &[&str]| observed(&[WEIGHT_LOAD_LOG, lines].concat());

        for name in ["Vulkan", "Vulkan0", "Vulkan1"] {
            let using = format!("whisper_backend_init_gpu: using {name} backend\n");
            let ok = with_state(&[
                "whisper_backend_init_gpu: device 0: Vulkan0 (type: 2)\n",
                "whisper_backend_init_gpu: found GPU device 0: Vulkan0 (type: 2, cnt: 0)\n",
                &using,
                "whisper_init_state: kv self size  =   10.49 MB\n",
            ]);
            assert!(ok.is_confirmed(), "{name}");

            // whisper.cpp logs "using" first, then falls back to CPU.
            let failed = format!("whisper_backend_init_gpu: failed to initialize {name} backend\n");
            let init_failed = with_state(&[&using, &failed]);
            assert!(!init_failed.is_confirmed(), "{name}");
            assert!(init_failed.saw_fallback(), "{name}");
        }

        let no_gpu = with_state(&[
            "whisper_backend_init_gpu: device 0: CPU (type: 0)\n",
            "whisper_backend_init_gpu: no GPU found\n",
        ]);
        assert!(!no_gpu.is_confirmed());
        assert!(no_gpu.saw_fallback());

        for other in ["CPU", "BLAS"] {
            let line = format!("whisper_backend_init: using {other} backend\n");
            assert!(!with_state(&[&line]).is_confirmed(), "{other}");
        }
    }

    #[test]
    fn load_qualification_classifies_failures_and_frees_rejected_loads() {
        let confirmed = observed(&["whisper_backend_init_gpu: using Vulkan0 backend\n"]);
        let fell_back = observed(&["whisper_backend_init_gpu: no GPU found\n"]);
        let silent = VulkanBackendLogObserver::default();
        let code = |result: Result<(), ContextError>| result.unwrap_err().code;

        assert_eq!(qualify_load(Ok(7), Some(&confirmed), "probe_failed"), Ok(7));
        // CI CPU mode has no observer.
        assert_eq!(qualify_load(Ok(7), None, "probe_failed"), Ok(7));

        // Out of memory after Vulkan came up stays retryable.
        let oom = || Err("failed to create Vulkan Whisper state".to_string());
        assert_eq!(
            code(qualify_load(oom(), Some(&confirmed), "context_failed")),
            "context_failed"
        );
        assert_eq!(
            code(qualify_load(oom(), Some(&silent), "context_failed")),
            "context_failed"
        );
        assert_eq!(
            code(qualify_load(oom(), Some(&fell_back), "context_failed")),
            "gpu_unsuitable"
        );

        for observer in [&fell_back, &silent] {
            let weights = std::rc::Rc::new(());
            let alive = std::rc::Rc::downgrade(&weights);
            let rejected = qualify_load(Ok(weights), Some(observer), "probe_failed");
            assert_eq!(rejected.unwrap_err().code, "gpu_unsuitable");
            assert!(alive.upgrade().is_none());
        }
    }

    /// A header-only Whisper model. whisper.cpp accepts a file without tensors
    /// ("assuming empty model for testing"), enough to load and create a state.
    fn write_empty_model(path: &std::path::Path) {
        const MAGIC: i32 = 0x6767_6d6c;
        // n_vocab, audio ctx/state/head/layer, text ctx/state/head/layer, n_mels, ftype
        const HPARAMS: [i32; 11] = [51864, 1500, 64, 1, 4, 448, 64, 1, 4, 80, 1];
        const MEL_FILTERS: [i32; 2] = [80, 201];
        let mut bytes = Vec::new();
        for value in [MAGIC].iter().chain(&HPARAMS).chain(&MEL_FILTERS) {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.resize(bytes.len() + 80 * 201 * size_of::<f32>(), 0);
        bytes.extend_from_slice(&0_i32.to_le_bytes()); // stored vocabulary
        std::fs::write(path, bytes).unwrap();
    }

    /// One test, because whisper.cpp's log callback is process-wide.
    #[test]
    fn loading_creates_the_state_while_the_backend_is_observed() {
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let paths = ["a", "b"].map(|name| dir.join(format!("voicetypr-empty-{pid}-{name}.bin")));
        for path in &paths {
            write_empty_model(path);
        }
        let [first, second] = paths.each_ref().map(|path| path.to_str().unwrap());
        let mut cache = None;

        let cpu = Ok(DeviceSelection::TestCpuFallback);
        let cached = ensure_context(&mut cache, first, &cpu, "context_failed")
            .unwrap_or_else(|err| panic!("CPU mode should load: {err:?}"));
        assert!(cached.state.is_some());

        // Without a GPU the load must be refused for the backend whisper.cpp
        // reported, which proves state creation ran under the observer. On a
        // machine with a GPU the same load succeeds with its state ready.
        let gpu = Ok(DeviceSelection::VulkanDevice(0));
        let refused = match ensure_context(&mut cache, second, &gpu, "context_failed") {
            Ok(cached) => {
                assert!(cached.state.is_some());
                None
            }
            Err(err) => Some(err),
        };
        if let Some(err) = refused {
            assert_eq!(err.code, "gpu_unsuitable");
            assert_ne!(
                err.message,
                VulkanBackendLogObserver::default().rejection_reason()
            );
            assert!(cache.is_none());
        }

        for path in &paths {
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn warm_probe_encode_accepts_fast_igpu_and_rejects_slow_gpu() {
        // Synthetic fast-iGPU warm encode duration well below `PROBE_MAX_ENCODE_MS`.
        assert_eq!(evaluate_probe_encode(690), Ok(690));
        assert_eq!(
            evaluate_probe_encode(PROBE_MAX_ENCODE_MS),
            Ok(PROBE_MAX_ENCODE_MS)
        );

        let slow = evaluate_probe_encode(PROBE_MAX_ENCODE_MS + 1).unwrap_err();
        assert_eq!(slow.code, "gpu_unsuitable");
    }
}
