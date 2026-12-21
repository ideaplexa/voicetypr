use super::*;

pub(crate) fn sink_factory<R: Runtime>(
    app: &AppHandle<R>,
    (eager, overlap): (bool, bool),
    (engine, model): (&str, &str),
    (speech_language, requested): (&str, &str),
    generation: u64,
    raw: &Path,
    compile_prompt: impl Fn(Option<&str>) -> Option<String> + Send + Sync + 'static,
) -> Option<StreamTapSinkFactory> {
    let mode = mode(eager, overlap, engine, model)?;
    let model_name = match mode {
        Mode::Eager => TURBO.to_owned(),
        Mode::Overlap => model.to_owned(),
    };
    if !crate::recording::queue::desktop_dictation(generation)
        || with_record(generation, |r| {
            r.eager_final = Some(Take {
                mode,
                raw: raw.to_owned(),
                ..Take::default()
            });
        })
        .is_none()
    {
        return None;
    }
    let app = app.clone();
    let raw = raw.to_owned();
    let spoken = Some(speech_language.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let language = language(spoken.as_deref());
    let speech_language = speech_language.to_owned();
    let requested = requested.to_owned();
    let overlap_sidecar = mode == Mode::Overlap && engine == PARAKEET;
    // Compile the scoped prompt inside the stream-tap worker closure rather than
    // synchronously on the hotkey start path so the start-app hint has settled.
    Some(Arc::new(move |rate, channels| {
        let sidecar = overlap_sidecar.then(|| {
            let sidecar_language = (!speech_language.is_empty()).then(|| {
                crate::commands::speech_language::resolve_for_source(
                    &app,
                    PARAKEET,
                    &model_name,
                    &requested,
                )
                .used()
                .unwrap_or(requested.as_str())
                .to_owned()
            });
            SidecarKey::new(&app, &model_name, sidecar_language, Some(generation))
        });
        let prompt = if sidecar.is_some() {
            String::new()
        } else {
            compile_prompt(spoken.as_deref()).unwrap_or_default()
        };
        if prompt.contains('\0') {
            return None;
        }
        let route = (mode, model_name.as_str(), sidecar.as_ref());
        attach(
            &app, generation, &raw, rate, channels, route, language, &prompt,
        )
        .map(|sink| Box::new(sink) as Box<dyn StreamTapSink>)
    }))
}

/// One plain sidecar transcribe, sent only when the sidecar is idle and holds
/// the model, so it never queues, spawns a child or loads a model.
pub(super) fn sidecar_decode<R: Runtime>(
    app: &AppHandle<R>,
    key: &SidecarKey,
) -> overlap::SidecarDecode {
    let app = app.clone();
    let key = key.clone();

    Arc::new(move |path, proceed| {
        let manager = app.state::<crate::parakeet::manager::ParakeetManager>();
        match tauri::async_runtime::block_on(manager.transcribe_if_idle(
            &key.model,
            path,
            key.language.clone(),
            key.vocabulary.clone(),
            proceed,
        )) {
            Ok(Some(response)) => Ok(response),
            Ok(None) => Err(Reason::Busy),
            Err(_) => Err(Reason::Native),
        }
    })
}

pub(super) fn supported_capture(rate: u32, channels: u16) -> bool {
    channels == 1 && matches!(rate, 16_000 | 44_100 | MAX_CAPTURE_RATE)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn attach<R: Runtime>(
    app: &AppHandle<R>,
    generation: u64,
    raw: &Path,
    rate: u32,
    channels: u16,
    (mode, model_name, sidecar): (Mode, &str, Option<&SidecarKey>),
    language: &'static str,
    prompt: &str,
) -> Option<Sink> {
    if !supported_capture(rate, channels) {
        with_record(generation, |r| {
            if let Some(t) = &mut r.eager_final {
                t.reason = Reason::InputFormat;
            }
        });
        return None;
    }
    let key = |model, speed| Key {
        mode,
        model,
        speed,
        language,
        prompt: prompt.to_owned(),
        sidecar: sidecar.cloned(),
    };
    let worker = |model, decode| Worker {
        mode,
        cancellation: app.state::<AppState>().cancellation_for(generation),
        generation,
        raw: raw.to_owned(),
        rate,
        language,
        prompt: prompt.to_owned(),
        model,
        sidecar: decode,
        gpu: true,
    };
    if let Some(sidecar) = sidecar {
        let decode = sidecar_decode(app, sidecar);
        return start(
            generation,
            worker(Weak::new(), Some(decode)),
            key(PathBuf::new(), false),
        );
    }
    let path = app
        .state::<AsyncRwLock<WhisperManager>>()
        .try_read()
        .ok()?
        .get_model_path(model_name)?;
    let speed = crate::commands::settings::read_whisper_speed_mode(app);
    let cache = app.state::<AsyncMutex<TranscriberCache>>();
    let model = cache.try_lock().ok()?.get_loaded(&path, speed)?;
    start_on_metal(
        generation,
        worker(Arc::downgrade(&model), None),
        &model,
        key(path, speed),
    )
}

pub(super) fn start_on_metal(
    generation: u64,
    worker: Worker,
    model: &Transcriber,
    key: Key,
) -> Option<Sink> {
    if model.backend() != "metal" {
        return None;
    }
    start(generation, worker, key)
}

pub(super) fn start(generation: u64, worker: Worker, key: Key) -> Option<Sink> {
    let (sink, pending) = worker.start()?;
    with_record(generation, |r| {
        let t = r.eager_final.as_mut()?;
        t.key = Some(key);
        t.pending = Some(pending);
        Some(())
    })
    .flatten()?;
    Some(sink)
}

pub(super) struct Sink {
    pub(super) send: mpsc::Sender<Vec<i16>>,
    pub(super) signals: Arc<Signals>,
    pub(super) budget: usize,
    pub(super) finalised: bool,
}

impl StreamTapSink for Sink {
    fn send_frame(&mut self, samples: &[i16]) {
        self.signals
            .delivered
            .fetch_add(samples.len(), Ordering::Release);
        if self.signals.abort.load(Ordering::Acquire)
            || self.signals.dropped.load(Ordering::Acquire)
        {
            return;
        }
        for chunk in samples.chunks(CHUNK_FRAMES) {
            let queued = self.signals.queued.fetch_add(chunk.len(), Ordering::AcqRel);
            if queued + chunk.len() > self.budget {
                self.signals.dropped.store(true, Ordering::Release);
                break;
            }
            if self.send.send(chunk.to_vec()).is_err() {
                break;
            }
        }
    }

    fn finalize(&mut self, dropped: u64) -> Option<StreamTapFinal> {
        self.finalised = true;
        if dropped != 0 {
            self.signals.dropped.store(true, Ordering::Release);
        }
        self.signals.eof.store(true, Ordering::Release);
        None
    }

    fn cancel(&mut self) {
        self.signals.abort.store(true, Ordering::Release);
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        if !self.finalised {
            self.cancel();
        }
    }
}
