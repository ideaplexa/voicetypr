use whisper_rs::FullParams;

/// whisper.cpp segment timestamps are centiseconds; negative values mean "unknown".
pub(super) fn whisper_centiseconds_to_ms(centiseconds: i64) -> Option<u64> {
    u64::try_from(centiseconds)
        .ok()
        .and_then(|value| value.checked_mul(10))
}

pub(super) fn apply_audio_ctx_override(audio_ctx: Option<i32>, mut set_audio_ctx: impl FnMut(i32)) {
    if let Some(ctx) = audio_ctx {
        log::info!("[PERFORMANCE] Using custom Whisper audio_ctx={ctx}");
        set_audio_ctx(ctx);
    } else {
        log::info!("[PERFORMANCE] Using full Whisper audio context");
    }
}

pub(in crate::whisper) unsafe extern "C" fn whisper_abort_callback<F: Fn() -> bool>(
    user_data: *mut std::ffi::c_void,
) -> bool {
    // SAFETY: full_with_cancel passes a live F, not a boxed trait object's address.
    let should_cancel = unsafe { &*user_data.cast::<F>() };
    should_cancel()
}

pub(super) fn full_with_cancel<F: Fn() -> bool + 'static>(
    state: &mut whisper_rs::WhisperState,
    mut params: FullParams<'_, '_>,
    audio: &[f32],
    should_cancel: F,
) -> Result<(), whisper_rs::WhisperError> {
    // whisper-rs 0.16.0's safe helper casts Box<dyn FnMut()> storage to F,
    // causing undefined behavior (including spurious encoder -6) and leaking it.
    // SAFETY: this concrete F stays alive and unmoved until synchronous full()
    // returns. whisper.cpp polls on the calling thread and does not retain the
    // callback beyond full(). Neither the callback nor its data escapes here.
    unsafe {
        params.set_abort_callback(Some(whisper_abort_callback::<F>));
        params.set_abort_callback_user_data(std::ptr::from_ref(&should_cancel).cast_mut().cast());
    }
    state.full(params, audio)
}
