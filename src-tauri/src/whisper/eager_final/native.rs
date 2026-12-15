use super::super::transcriber::{
    cs_to_sample, speech_gaps, splice_recovered, whisper_abort_callback, DecodedSpan, Transcriber,
    GAP_GUARD_MAX_NO_SPEECH_PROB,
};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::{Condvar, Mutex, MutexGuard};
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperState, WhisperSysContext, WhisperSysState,
};

pub(super) const WINDOW: usize = 480_000;
pub(super) const LOOKAHEAD: usize = 200;
pub(super) const HISTORY: usize = 320;

#[repr(C)]
struct Feed {
    ready: unsafe extern "C" fn(
        *mut c_void,
        c_int,
        c_int,
        *mut *const f32,
        *mut c_int,
        *mut bool,
    ) -> bool,
    user: *mut c_void,
    prompt: *const c_char,
    require_gpu: bool,
}

type Source<'a> = dyn FnMut(usize, usize, Option<Window>) -> Option<Window> + 'a;

pub(super) struct Window {
    pub samples: Vec<f32>,
    pub available: usize,
    pub eof: bool,
    pub lookahead: Vec<f32>,
}

struct Handoff<'a, 'b> {
    source: &'a mut Source<'b>,
    current: Option<Window>,
}

unsafe extern "C" {
    fn voicetypr_whisper_eager_marker_v1(
        _: *mut WhisperSysContext,
        _: *mut WhisperSysState,
        _: c_int,
        _: *mut c_void,
    );
}

unsafe extern "C" fn supply(
    user: *mut c_void,
    first: c_int,
    need: c_int,
    samples: *mut *const f32,
    available: *mut c_int,
    eof: *mut bool,
) -> bool {
    let (Ok(first), Ok(need)) = (usize::try_from(first), usize::try_from(need)) else {
        return false;
    };
    let handoff = unsafe { &mut *user.cast::<Handoff<'_, '_>>() };
    let previous = handoff.current.take();
    handoff.current = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        (handoff.source)(first, need, previous)
    }))
    .ok()
    .flatten();
    let Some(window) = &handoff.current else {
        return false;
    };
    if window.samples.len() != window.available.saturating_sub(first) || window.available > need {
        return false;
    }
    unsafe {
        *samples = window.samples.as_ptr();
        *available = window.available as c_int;
        *eof = window.eof;
    }
    true
}

pub(super) fn run<C: Fn() -> bool>(
    state: &mut WhisperState,
    mut params: FullParams<'_, '_>,
    source: &mut Source<'_>,
    cancelled: &C,
    prompt: &CStr,
    require_gpu: bool,
) -> Result<(), ()> {
    let mut handoff = Handoff {
        source,
        current: None,
    };
    let mut feed = Feed {
        ready: supply,
        user: std::ptr::from_mut(&mut handoff).cast(),
        prompt: prompt.as_ptr(),
        require_gpu,
    };
    unsafe {
        params.set_progress_callback(Some(voicetypr_whisper_eager_marker_v1));
        params.set_progress_callback_user_data(std::ptr::from_mut(&mut feed).cast());
        params.set_abort_callback(Some(whisper_abort_callback::<C>));
        params.set_abort_callback_user_data(std::ptr::from_ref(cancelled).cast_mut().cast());
    }
    state.full(params, &[0.0]).map_err(|_| ())
}

pub(super) fn params(language: &str) -> FullParams<'_, 'static> {
    let mut params = FullParams::new(SamplingStrategy::BeamSearch {
        beam_size: 5,
        patience: -1.0,
    });
    let logical = std::thread::available_parallelism().map_or(4, |n| n.get());
    params.set_n_threads(crate::whisper::threads::whisper_threads(
        crate::whisper::threads::physical_cores(),
        logical,
    ));
    params.set_language(Some(language));
    params.set_no_context(false);
    params.set_no_timestamps(false);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params.set_suppress_blank(true);
    params.set_suppress_nst(true);
    params.set_no_speech_thold(0.6);
    params.set_entropy_thold(2.4);
    params.set_logprob_thold(-1.0);
    params.set_temperature(0.2);
    params.set_temperature_inc(0.2);
    params.set_max_initial_ts(1.0);
    params.set_max_len(0);
    params.set_length_penalty(-1.0);
    params
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Segment(pub String, pub i64, pub i64);

pub(super) fn segments(state: &WhisperState, repair: bool) -> Vec<Segment> {
    state
        .as_iter()
        .filter(|s| !repair || s.no_speech_probability() < GAP_GUARD_MAX_NO_SPEECH_PROB)
        .map(|s| Segment(s.to_string(), s.start_timestamp(), s.end_timestamp()))
        .collect()
}

pub(super) fn repair(
    context: &WhisperContext,
    parameters: FullParams<'_, '_>,
    pcm: &[f32],
    segments: &mut Vec<Segment>,
    cancelled: &impl Fn() -> bool,
    prompt: &CStr,
    require_gpu: bool,
) -> Result<(), ()> {
    let mut decoded: Vec<_> = std::mem::take(segments)
        .into_iter()
        .map(|Segment(text, start_cs, end_cs)| DecodedSpan {
            text,
            start_cs,
            end_cs,
        })
        .collect();
    for (index, lo, hi) in speech_gaps(&decoded, pcm).into_iter().rev() {
        if cancelled() {
            return Err(());
        }
        let Some(span) = pcm.get(cs_to_sample(lo)..cs_to_sample(hi).min(pcm.len())) else {
            continue;
        };
        if span.is_empty() {
            continue;
        }
        let mut state = context.create_state().map_err(|_| ())?;
        let mut source = |first, need, _| batch_window(span, first, need);
        run(
            &mut state,
            parameters.clone(),
            &mut source,
            cancelled,
            prompt,
            require_gpu,
        )?;
        let recovered = self::segments(&state, true)
            .into_iter()
            .map(|Segment(text, start_cs, end_cs)| DecodedSpan {
                text,
                start_cs,
                end_cs,
            })
            .collect();
        splice_recovered(&mut decoded, index, lo, hi, recovered);
    }
    if cancelled() {
        return Err(());
    }
    *segments = decoded
        .into_iter()
        .map(|s| Segment(s.text, s.start_cs, s.end_cs))
        .collect();
    Ok(())
}

pub(super) fn batch_window(pcm: &[f32], first: usize, need: usize) -> Option<Window> {
    let available = pcm.len().min(need);
    let samples = if first >= available {
        Vec::new()
    } else {
        pcm[first..available].to_vec()
    };
    Some(Window {
        samples,
        available,
        eof: true,
        lookahead: Vec::new(),
    })
}

impl Transcriber {
    pub(super) fn eager_context(&self) -> &WhisperContext {
        &self.context
    }
}

#[derive(Default)]
struct Admission {
    eager: bool,
    eager_waiting: u32,
    stock: u32,
}

#[derive(Clone, Copy)]
enum Role {
    Preview,
    Final,
    Eager,
}

#[derive(Default)]
pub(crate) struct ModelLease {
    state: Mutex<Admission>,
    changed: Condvar,
}

impl ModelLease {
    fn state(&self) -> MutexGuard<'_, Admission> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn preview(&self) -> Lease<'_> {
        self.enter(Role::Preview)
    }

    pub(crate) fn final_decode(&self) -> Lease<'_> {
        self.enter(Role::Final)
    }

    pub(super) fn eager(&self) -> Lease<'_> {
        self.enter(Role::Eager)
    }

    fn blocked(state: &Admission, role: Role) -> bool {
        match role {
            Role::Preview => state.eager || state.eager_waiting != 0,
            Role::Final => state.eager,
            Role::Eager => state.eager || state.stock != 0,
        }
    }

    fn enter(&self, role: Role) -> Lease<'_> {
        let mut state = self.state();
        let eager = matches!(role, Role::Eager);
        state.eager_waiting += u32::from(eager);
        while Self::blocked(&state, role) {
            state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        if eager {
            state.eager_waiting -= 1;
            state.eager = true;
        } else {
            state.stock += 1;
        }
        Lease(self, eager)
    }
}

pub(crate) struct Lease<'a>(&'a ModelLease, bool);

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        if self.1 {
            state.eager = false;
        } else {
            state.stock -= 1;
        }
        drop(state);
        self.0.changed.notify_all();
    }
}
