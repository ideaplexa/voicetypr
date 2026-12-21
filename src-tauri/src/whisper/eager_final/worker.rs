use super::*;

pub(super) struct Worker {
    pub(super) mode: Mode,
    pub(super) cancellation: CancellationToken,
    pub(super) generation: u64,
    pub(super) raw: PathBuf,
    pub(super) rate: u32,
    pub(super) language: &'static str,
    pub(super) prompt: String,
    pub(super) model: Weak<Transcriber>,
    pub(super) sidecar: Option<overlap::SidecarDecode>,
    pub(super) gpu: bool,
}

impl Worker {
    pub(super) fn start(self) -> Option<(Sink, Pending)> {
        let (send, receive) = mpsc::channel();
        let budget = self.rate as usize * FEED_SECONDS;
        let (done, result) = oneshot::channel();
        let signals = Arc::new(Signals::default());
        signals.rate.store(self.rate, Ordering::Release);
        let control = signals.clone();
        std::thread::Builder::new()
            .name("whisper-eager-final".into())
            .spawn(move || {
                let _ = done.send(self.run(receive, &control));
            })
            .ok()?;
        Some((
            Sink {
                send,
                signals: signals.clone(),
                budget,
                finalised: false,
            },
            Pending {
                stop: signals,
                result: Some(result),
            },
        ))
    }

    fn run(self, rx: mpsc::Receiver<Vec<i16>>, signals: &Arc<Signals>) -> Result<Output, Reason> {
        let stopped = {
            let signals = signals.clone();
            let cancellation = self.cancellation.clone();
            let generation = self.generation;
            move || {
                signals.abort.load(Ordering::Acquire)
                    || cancellation.is_cancelled()
                    || take::abandoned(generation)
                    || vad_shadow::native_stopping()
            }
        };
        let result = match self.mode {
            Mode::Eager => self.decode(&rx, signals, &stopped),
            Mode::Overlap => self.overlap(rx, signals, stopped.clone()),
        };
        result.map_err(|reason| {
            if signals.dropped.load(Ordering::Acquire) {
                Reason::TapGap
            } else if reason == Reason::Native && stopped() {
                Reason::Cancelled
            } else {
                reason
            }
        })
    }

    fn decode(
        &self,
        rx: &mpsc::Receiver<Vec<i16>>,
        signals: &Signals,
        stopped: &impl Fn() -> bool,
    ) -> Result<Output, Reason> {
        let cancelled = || stopped() || signals.dropped.load(Ordering::Acquire);
        let mut pcm = Pcm::new(self.rate)?;
        pcm.fill(
            rx,
            signals,
            native::WINDOW + native::LOOKAHEAD + 1,
            &cancelled,
        )?;
        if !use_window_local(pcm.total) {
            return Err(Reason::Short);
        }
        let _exit = vad_shadow::admit_native().ok_or(Reason::Cancelled)?;
        let model = self.model.upgrade().ok_or(Reason::NoModel)?;
        let ctx = model.eager_context();
        let mut turn = Some(engine_turn(&cancelled)?);
        let mut model_lease = Some(model.eager_model.eager());
        if cancelled() {
            return Err(Reason::Cancelled);
        }
        let mut state = ctx.create_state().map_err(|_| Reason::Native)?;
        let parameters = native::params(self.language);
        let prompt = std::ffi::CString::new(self.prompt.as_str()).map_err(|_| Reason::Mismatch)?;
        let mut terminal = None;
        let mut failure = Reason::Native;
        let mut early = false;
        let mut source = |first, need, previous| {
            if early {
                signals.windows.fetch_add(1, Ordering::Relaxed);
            }
            early = false;
            drop(model_lease.take());
            drop(turn.take());
            let window = pcm
                .recycle(previous, first)
                .and_then(|()| pcm.fill(rx, signals, need, &cancelled))
                .and_then(|()| pcm.window(first, need));
            let win = match window {
                Ok(w) => w,
                Err(e) => {
                    failure = e;
                    return None;
                }
            };
            let engine = match engine_turn(&cancelled) {
                Ok(lease) => lease,
                Err(e) => {
                    failure = e;
                    return None;
                }
            };
            model_lease = Some(model.eager_model.eager());
            turn = Some(engine);
            if win.eof {
                terminal.get_or_insert_with(Instant::now);
            }
            early = !signals.eof.load(Ordering::Acquire) && !win.eof;
            if early {
                signals.admitted.fetch_add(1, Ordering::Relaxed);
            }
            (!cancelled()).then_some(win)
        };
        let decode = native::run(
            &mut state,
            parameters.clone(),
            &mut source,
            &cancelled,
            &prompt,
            self.gpu,
        );
        let mut pieces = native::segments(&state, false);
        if turn.is_none() {
            turn = Some(cleanup_turn());
            model_lease = Some(model.eager_model.eager());
        }
        drop(state);
        drop(model_lease.take());
        drop(turn.take());
        decode.map_err(|()| failure)?;
        if cancelled() {
            return Err(Reason::Cancelled);
        }
        let tail = terminal.ok_or(Reason::Native)?;
        signals.stages.set(0, tail.elapsed());
        let mut mark = Instant::now();
        let mut next = 1;
        let mut lap = || {
            signals
                .stages
                .set(next, std::mem::replace(&mut mark, Instant::now()).elapsed());
            next += 1;
        };
        while !signals.wav_ready.load(Ordering::Acquire) {
            if cancelled() {
                return Err(Reason::Cancelled);
            }
            std::thread::sleep(TICK);
        }
        lap();
        let mut wav = read_pre_gain_pcm(&self.raw).map_err(|_| Reason::Mismatch)?;
        lap();
        if !pcm.matches(&wav) {
            return Err(Reason::Mismatch);
        }
        lap();
        let gain = whisper_gain(&wav);
        for sample in &mut wav {
            *sample = (*sample * gain).clamp(-1.0, 1.0);
        }
        lap();
        let _turn = engine_turn(&cancelled)?;
        let _model = model.eager_model.eager();
        lap();
        native::repair(
            ctx,
            parameters,
            &wav,
            &mut pieces,
            &cancelled,
            &prompt,
            self.gpu,
        )
        .map_err(|_| Reason::Native)?;
        lap();
        if pieces.is_empty() || cancelled() {
            return Err(Reason::Native);
        }
        Ok(Output {
            pieces,
            samples: pcm.total,
            tail: tail.elapsed(),
            cut: None,
            sidecar: None,
        })
    }
}

fn engine_turn(
    cancelled: &impl Fn() -> bool,
) -> Result<crate::transcription::engine_priority::EngineTurn<'static>, Reason> {
    if cancelled() {
        return Err(Reason::Cancelled);
    }
    let turn = tauri::async_runtime::block_on(ENGINE.acquire(EngineUse::UploadWindow, cancelled))
        .ok_or(Reason::Cancelled)?;
    if cancelled() {
        return Err(Reason::Cancelled);
    }
    Ok(turn)
}

fn cleanup_turn() -> crate::transcription::engine_priority::EngineTurn<'static> {
    ENGINE.acquire_blocking(EngineUse::UploadWindow)
}
