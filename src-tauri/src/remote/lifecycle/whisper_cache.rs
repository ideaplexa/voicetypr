use std::sync::{Arc, Mutex, Weak};

use crate::whisper::cache::TranscriberCache;

// Pressure and the Windows ONNX loader may need the cache while the manager
// is draining requests. The registry must not extend a Metal model's lifetime
// past server shutdown. Never hold its lock during cache or model work.
static REMOTE_WHISPER_CACHE: Mutex<Weak<Mutex<TranscriberCache>>> = Mutex::new(Weak::new());

pub(crate) fn remote_whisper_cache_handle() -> Option<Arc<Mutex<TranscriberCache>>> {
    REMOTE_WHISPER_CACHE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .upgrade()
}

pub(super) fn set_remote_whisper_cache_handle(handle: Option<Arc<Mutex<TranscriberCache>>>) {
    *REMOTE_WHISPER_CACHE
        .lock()
        .unwrap_or_else(|error| error.into_inner()) =
        handle.as_ref().map(Arc::downgrade).unwrap_or_default();
}
