//! Recorder tap glue for cross-engine Parakeet + TinyASR live routing.

use super::*;
use crate::recognition::audio_routing::AudioRoutingPlan;
use crate::tinyasr::live::{self, ParakeetChunk, ParakeetStream, ParakeetStreams};
use crate::tinyasr::manager as tiny_manager;

fn sink_eligible(
    tap: bool,
    engine: bool,
    live_preview_mode: bool,
    headless: bool,
    config: &RecordingConfig,
    plan: &AudioRoutingPlan,
) -> bool {
    tap && engine
        && live_preview_mode
        && !headless
        && config.transcription_task == TRANSCRIPTION_TASK_TRANSCRIBE
        && plan.live_cross_engine()
        && parakeet_preview_runs(
            std::env::consts::OS,
            std::env::consts::ARCH,
            &plan.primary.model,
            crate::onnx_runtime::require_cpu,
        )
}

pub(in crate::commands::audio) fn sink_factory(
    app: &AppHandle,
    config: &RecordingConfig,
    plan: &AudioRoutingPlan,
    (tap, engine, live_preview_mode): (bool, bool, bool),
    recording_generation: u64,
    display: PreviewDisplayPolicy,
) -> Option<StreamTapSinkFactory> {
    let headless = crate::recording::headless::is(recording_generation);
    if !sink_eligible(tap, engine, live_preview_mode, headless, config, plan) {
        return None;
    }
    crate::runtime_pressure::power().preview_multiplier()?;
    let dir = tiny_manager::root(app).ok()?;
    let stream_engine = parakeet_stream_engine_for_app(app, &plan.primary.model)?;
    let plan = plan.clone();
    let model = plan.primary.model.clone();
    let app = app.clone();
    Some(Arc::new(move |sample_rate, channels| {
        let gate = Arc::new(Mutex::new(StreamSessionGate::new(recording_generation)));
        let (emit_app, display) = (app.clone(), display.clone());
        let emit = Arc::new(move |event: TranscriptionStreamEvent| {
            let cancelled = matches!(event, TranscriptionStreamEvent::Cancelled { .. });
            if cancelled || !recording_generation_is_stale(recording_generation) {
                emit_stream_event_with_display(&emit_app, &gate, event, &display);
            }
        });
        let vocabulary_app = app.clone();
        let packs = live::Packs::new(dir.clone(), plan.spoken.clone(), move || {
            crate::writing::vocabulary_scope::load(&vocabulary_app, Some(recording_generation))
                .unwrap_or_default()
        });
        let language_app = app.clone();
        let language = Arc::new(move |language: &str| {
            if recording_generation_is_stale(recording_generation) {
                return;
            }
            if let Err(error) = emit_to_window(
                &language_app,
                "pill",
                "dictation-language",
                serde_json::json!({ "generation": recording_generation, "language": language }),
            ) {
                log::warn!("Failed to emit dictation language: {error}");
            }
        });
        let parakeet = parakeet_streams(&app, &model, stream_engine, recording_generation)?;
        let format = (sample_rate, channels);
        live::open_cross(
            recording_generation,
            &plan.requested,
            plan.clone(),
            packs,
            parakeet,
            format,
            emit,
            language,
        )
        .map(|sink| Box::new(sink) as Box<dyn StreamTapSink>)
    }))
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
fn parakeet_streams(
    app: &AppHandle,
    model: &str,
    stream_engine: ParakeetStreamEngine,
    generation: u64,
) -> Option<impl ParakeetStreams> {
    Some(ParakeetStreamsAdapter {
        app: app.clone(),
        model: model.to_owned(),
        stream_engine,
        generation,
    })
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
fn parakeet_streams(
    app: &AppHandle,
    model: &str,
    _stream_engine: ParakeetStreamEngine,
    _generation: u64,
) -> Option<impl ParakeetStreams> {
    app.try_state::<ParakeetManager>()?
        .preview_engine(app, model)?;
    Some(ParakeetStreamsAdapter {
        app: app.clone(),
        model: model.to_owned(),
    })
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
struct ParakeetStreamsAdapter {
    app: AppHandle,
    model: String,
    stream_engine: ParakeetStreamEngine,
    generation: u64,
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
impl ParakeetStreams for ParakeetStreamsAdapter {
    fn open(
        &mut self,
        language: &str,
    ) -> Result<
        (
            Box<dyn ParakeetStream>,
            std::sync::mpsc::Receiver<ParakeetChunk>,
        ),
        &'static str,
    > {
        let (tx, rx) = std::sync::mpsc::channel();
        let app = self.app.clone();
        let model = self.model.clone();
        let stream_engine = self.stream_engine;
        let generation = self.generation;
        let language = if stream_engine.accepts_language_hint() {
            Some(language.to_owned())
        } else {
            None
        };
        let handle = tauri::async_runtime::block_on(async move {
            let manager = app.state::<ParakeetManager>();
            manager
                .load_model(&app, &model)
                .await
                .map_err(|_| "Cannot load Parakeet model")?;
            manager
                .open_stream_for_take(
                    crate::parakeet::manager::ParakeetStreamRequest {
                        app: app.clone(),
                        model_name: &model,
                        language,
                        sample_rate: 16_000,
                        channels: 1,
                        engine: stream_engine,
                        chunk_ms: matches!(stream_engine, ParakeetStreamEngine::Eou).then_some(320),
                        config: matches!(stream_engine, ParakeetStreamEngine::SlidingWindow)
                            .then_some(ParakeetStreamConfig::streaming()),
                    },
                    Some(generation),
                    move |partial| {
                        let chunk = if partial.is_confirmed {
                            ParakeetChunk::Committed(partial.text)
                        } else {
                            ParakeetChunk::TentativeTail(partial.text)
                        };
                        let _ = tx.send(chunk);
                    },
                )
                .await
        })
        .map_err(|_| "Cannot open Parakeet stream")?;
        Ok((
            Box::new(SidecarStream {
                handle,
                pending: Vec::new(),
            }),
            rx,
        ))
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
struct SidecarStream {
    handle: ParakeetStreamHandle,
    pending: Vec<i16>,
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
impl SidecarStream {
    fn flush(&mut self, all: bool) -> Result<(), &'static str> {
        const CHUNK: usize = 1_600;
        while self.pending.len() >= CHUNK || (all && !self.pending.is_empty()) {
            let take = self.pending.len().min(CHUNK);
            let chunk: Vec<i16> = self.pending.drain(..take).collect();
            self.handle
                .send_chunk(&chunk)
                .map_err(|_| "Parakeet stream failed")?;
        }
        Ok(())
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
impl ParakeetStream for SidecarStream {
    fn push(&mut self, samples: &[f32]) -> Result<(), &'static str> {
        self.pending.extend(
            samples
                .iter()
                .map(|sample| (sample.clamp(-1.0, 1.0) * 32768.0).round() as i16),
        );
        self.flush(false)
    }

    fn finish(&mut self) -> Result<String, &'static str> {
        self.flush(true)?;
        tauri::async_runtime::block_on(self.handle.finalize())
            .map_err(|_| "Parakeet stream final failed")
    }

    fn cancel(&mut self) {
        self.handle.cancel();
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
struct ParakeetStreamsAdapter {
    app: AppHandle,
    model: String,
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
impl ParakeetStreams for ParakeetStreamsAdapter {
    fn open(
        &mut self,
        _language: &str,
    ) -> Result<
        (
            Box<dyn ParakeetStream>,
            std::sync::mpsc::Receiver<ParakeetChunk>,
        ),
        &'static str,
    > {
        let engine = self
            .app
            .try_state::<ParakeetManager>()
            .and_then(|manager| manager.preview_engine(&self.app, &self.model))
            .ok_or("Parakeet preview unavailable")?;
        let (tx, rx) = std::sync::mpsc::channel();
        Ok((
            Box::new(OnnxStream {
                engine: Box::new(engine),
                planner: crate::parakeet::live_preview::StreamPlanner::new(),
                full: Vec::new(),
                shown_committed: String::new(),
                shown_tentative: String::new(),
                partial: Some(tx),
                stopped: false,
            }),
            rx,
        ))
    }
}

#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
struct OnnxStream {
    engine: Box<dyn crate::parakeet::live_preview::PreviewEngine>,
    planner: crate::parakeet::live_preview::StreamPlanner,
    full: Vec<f32>,
    shown_committed: String,
    shown_tentative: String,
    partial: Option<std::sync::mpsc::Sender<ParakeetChunk>>,
    stopped: bool,
}

#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
impl OnnxStream {
    fn emit(&mut self, partial: crate::parakeet::live_preview::StreamPartial) {
        let Some(sender) = &self.partial else {
            return;
        };
        if partial.committed != self.shown_committed {
            self.shown_committed = partial.committed.clone();
            self.shown_tentative.clear();
            let _ = sender.send(ParakeetChunk::Committed(partial.committed));
        }
        if partial.tentative != self.shown_tentative {
            self.shown_tentative = partial.tentative.clone();
            let _ = sender.send(ParakeetChunk::TentativeTail(partial.tentative));
        }
    }
}

#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
impl ParakeetStream for OnnxStream {
    fn push(&mut self, samples: &[f32]) -> Result<(), &'static str> {
        self.full.extend_from_slice(samples);
        self.planner.push(samples);
        if self.stopped || !self.planner.due() {
            return Ok(());
        }
        let started = std::time::Instant::now();
        let stopped = self.stopped;
        let output = {
            let window = self.planner.window();
            crate::parakeet::live_preview::PreviewEngine::decode(&mut *self.engine, window, &|| {
                stopped
            })
        };
        match output {
            Some(output) => {
                self.planner.rest_after(started.elapsed());
                if let Some(partial) = self.planner.apply(&output) {
                    self.emit(partial);
                }
            }
            None => self.planner.skipped(),
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<String, &'static str> {
        if self.stopped {
            return Err("Parakeet preview unavailable");
        }
        let stopped = self.stopped;
        crate::parakeet::live_preview::PreviewEngine::decode(&mut *self.engine, &self.full, &|| {
            stopped
        })
        .map(|output| output.text)
        .ok_or("Parakeet preview unavailable")
    }

    fn cancel(&mut self) {
        self.stopped = true;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::*;

    struct ScriptedPreview {
        calls: Arc<AtomicUsize>,
        max_window: Arc<AtomicUsize>,
    }

    impl crate::parakeet::live_preview::PreviewEngine for ScriptedPreview {
        fn decode(
            &mut self,
            samples: &[f32],
            _stopped: &(dyn Fn() -> bool + Sync),
        ) -> Option<crate::parakeet::onnx::slot::Output> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.max_window.fetch_max(samples.len(), Ordering::SeqCst);
            Some(crate::parakeet::onnx::slot::Output {
                text: "hello".into(),
                words: vec![crate::parakeet::onnx::slot::Word {
                    text: "hello".into(),
                    start: 0.0,
                    end: 0.5,
                }],
            })
        }
    }

    #[test]
    fn onnx_cross_stream_keeps_windows_bounded_and_advances_commits() {
        let (tx, rx) = std::sync::mpsc::channel();
        let calls = Arc::new(AtomicUsize::new(0));
        let max_window = Arc::new(AtomicUsize::new(0));
        let mut stream = OnnxStream {
            engine: Box::new(ScriptedPreview {
                calls: calls.clone(),
                max_window: max_window.clone(),
            }),
            planner: crate::parakeet::live_preview::StreamPlanner::new(),
            full: Vec::new(),
            shown_committed: String::new(),
            shown_tentative: String::new(),
            partial: Some(tx),
            stopped: false,
        };
        let frame = vec![0.1f32; 16_000];
        for _ in 0..40 {
            stream.push(&frame).unwrap();
        }
        let chunks: Vec<ParakeetChunk> = rx.try_iter().collect();
        assert!(
            chunks.iter().any(
                |chunk| matches!(chunk, ParakeetChunk::Committed(text) if text.contains("hello"))
            ),
            "{chunks:?}"
        );
        assert!(max_window.load(Ordering::SeqCst) <= 15 * 16_000);
        assert!(calls.load(Ordering::SeqCst) <= 45);
        assert_eq!(stream.finish().unwrap(), "hello");
    }
}
