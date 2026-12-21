use std::sync::{Arc, Mutex};

// The ONNX loader needs to evict the remote Whisper model even while the
// manager is awaiting a draining request. Never hold this registry lock while
// waiting for the cache or doing model work.
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
static REMOTE_WHISPER_CACHE: Mutex<Option<Arc<Mutex<crate::whisper::cache::TranscriberCache>>>> =
    Mutex::new(None);

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub(crate) fn remote_whisper_cache_handle(
) -> Option<Arc<Mutex<crate::whisper::cache::TranscriberCache>>> {
    let handle = REMOTE_WHISPER_CACHE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    handle
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub(super) fn set_remote_whisper_cache_handle(
    handle: Option<Arc<Mutex<crate::whisper::cache::TranscriberCache>>>,
) {
    let previous = std::mem::replace(
        &mut *REMOTE_WHISPER_CACHE
            .lock()
            .unwrap_or_else(|error| error.into_inner()),
        handle,
    );
    drop(previous);
}
