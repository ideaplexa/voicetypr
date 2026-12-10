//! The arms: Core ML encoder + own frontend/decoder, the own CPU path, and the
//! shipped FluidAudio sidecar as a separate process.

use crate::{
    bucket::{self, Bucket, BUCKET_SECONDS},
    shim::{Encoder, Shim, Units},
};
use rust_speech_cpu::{CompactOutput, Model};
use speech_bench::{
    engine::{own_strict, ChunkOutput, Engine},
    failure::{Failure, Result, OWN_RUN},
};
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    rc::Rc,
    time::Instant,
};

pub const COREML_RUN: Failure = Failure(3101);
pub const FLUID_RUN: Failure = Failure(3102);

fn elapsed_ns(start: Instant) -> u64 {
    start.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64
}

pub fn strict(out: &CompactOutput) -> Vec<u8> {
    let steps = out.steps.iter().map(|s| {
        [
            s.frame,
            s.token,
            s.token_runner_up,
            s.token_margin.to_bits(),
            s.duration,
            s.duration_runner_up,
            s.duration_margin.to_bits(),
            s.advanced_frames,
            s.forced_symbol_limit,
        ]
    });
    own_strict(&out.tokens, steps, &out.text)
}

pub struct Cpu(pub Rc<Model>);

impl Engine for Cpu {
    fn chunk(&mut self, samples: &[f32]) -> Result<ChunkOutput> {
        let out = self
            .0
            .transcribe_compact(samples, &|| false)
            .map_err(|_| OWN_RUN)?;
        Ok(ChunkOutput {
            strict: strict(&out),
            text: out.text,
            stage_ns: out.stage_ns,
        })
    }
}

pub struct CoreMl {
    pub model: Rc<Model>,
    pub encoders: Vec<Encoder>,
    pub predict_ns: u64,
}

impl CoreMl {
    /// Loads every bucket function; returns the arm and per-bucket load ns.
    pub fn load(
        model: Rc<Model>,
        shim: &Rc<Shim>,
        compiled: &Path,
        units: Units,
    ) -> std::result::Result<(Self, Vec<u64>), &'static str> {
        let mut encoders = Vec::new();
        let mut load_ns = Vec::new();
        for seconds in BUCKET_SECONDS {
            let (encoder, ns) = shim.load(compiled, Bucket::new(seconds), units)?;
            encoders.push(encoder);
            load_ns.push(ns);
        }
        Ok((
            Self {
                model,
                encoders,
                predict_ns: 0,
            },
            load_ns,
        ))
    }

    /// PCM to final text through the Core ML encoder.
    pub fn transcribe(
        &mut self,
        samples: &[f32],
    ) -> std::result::Result<CompactOutput, &'static str> {
        let start = Instant::now();
        let (features, frames) = self.model.features(samples).map_err(|_| "FRONTEND")?;
        let padded = bucket::pad(&features, frames).ok_or("BUCKET")?;
        let frontend_ns = elapsed_ns(start);
        let start = Instant::now();
        let encoder = self
            .encoders
            .iter_mut()
            .find(|e| e.bucket == padded.bucket)
            .ok_or("BUCKET")?;
        let (encoded, predict_ns) = encoder.encode(&padded)?;
        let encoder_ns = elapsed_ns(start);
        self.predict_ns = predict_ns;
        let start = Instant::now();
        let valid = padded.valid_encoder_frames;
        let mut out = self
            .model
            .decode_encoder_output(encoded, valid, valid, &|| false)
            .map_err(|_| "DECODE")?;
        out.stage_ns = [frontend_ns, encoder_ns, elapsed_ns(start)];
        Ok(out)
    }
}

impl Engine for CoreMl {
    fn chunk(&mut self, samples: &[f32]) -> Result<ChunkOutput> {
        let out = self.transcribe(samples).map_err(|_| COREML_RUN)?;
        Ok(ChunkOutput {
            strict: strict(&out),
            text: out.text,
            stage_ns: out.stage_ns,
        })
    }
}

/// The shipped sidecar binary speaking its JSON-lines protocol; every chunk is
/// written as a private f32 WAV, transcribed, and deleted.
pub struct Fluid {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    scratch: PathBuf,
    calls: u64,
}

impl Fluid {
    pub fn start(binary: &Path, scratch: &Path) -> std::result::Result<Self, &'static str> {
        let mut child = Command::new(binary)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "FLUID_SPAWN")?;
        let stdin = child.stdin.take().ok_or("FLUID_SPAWN")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("FLUID_SPAWN")?);
        let mut fluid = Self {
            child,
            stdin,
            stdout,
            scratch: scratch.to_path_buf(),
            calls: 0,
        };
        let reply = fluid.request(&serde_json::json!({
            "type": "load_model",
            "model_id": "parakeet-tdt-0.6b-v3",
            "model_version": "v3",
            "force_download": false,
        }))?;
        if reply.get("type").and_then(|t| t.as_str()) != Some("status")
            || reply.get("loadedModel").and_then(|m| m.as_str()) != Some("parakeet-tdt-0.6b-v3")
        {
            return Err("FLUID_LOAD");
        }
        Ok(fluid)
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    fn request(
        &mut self,
        message: &serde_json::Value,
    ) -> std::result::Result<serde_json::Value, &'static str> {
        let mut line = serde_json::to_vec(message).map_err(|_| "FLUID_IO")?;
        line.push(b'\n');
        self.stdin.write_all(&line).map_err(|_| "FLUID_IO")?;
        self.stdin.flush().map_err(|_| "FLUID_IO")?;
        loop {
            let mut reply = String::new();
            if self.stdout.read_line(&mut reply).map_err(|_| "FLUID_IO")? == 0 {
                return Err("FLUID_EXIT");
            }
            let Ok(value) = serde_json::from_str::<serde_json::Value>(reply.trim()) else {
                continue;
            };
            match value.get("type").and_then(|t| t.as_str()) {
                Some("status" | "transcription") => return Ok(value),
                Some("error") => return Err("FLUID_ERROR"),
                _ => continue,
            }
        }
    }

    pub fn transcribe(&mut self, samples: &[f32]) -> std::result::Result<String, &'static str> {
        self.calls += 1;
        let path = self.scratch.join(format!("chunk-{}.wav", self.calls));
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let written = (|| {
            let mut wav = hound::WavWriter::create(&path, spec).ok()?;
            for &s in samples {
                wav.write_sample(s).ok()?;
            }
            wav.finalize().ok()
        })();
        let reply = match written {
            Some(()) => self.request(&serde_json::json!({
                "type": "transcribe",
                "audio_path": path.to_str().ok_or("PATH"),
            })),
            None => Err("FLUID_WAV"),
        };
        let _ = std::fs::remove_file(&path);
        let reply = reply?;
        if reply.get("type").and_then(|t| t.as_str()) != Some("transcription") {
            return Err("FLUID_REPLY");
        }
        reply
            .get("text")
            .and_then(|t| t.as_str())
            .map(str::to_owned)
            .ok_or("FLUID_REPLY")
    }
}

impl Drop for Fluid {
    /// Asks the sidecar to shut down and reaps exactly the child it started.
    fn drop(&mut self) {
        let _ = self.stdin.write_all(b"{\"type\":\"shutdown\"}\n");
        let _ = self.stdin.flush();
        for _ in 0..100 {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Engine for Fluid {
    fn chunk(&mut self, samples: &[f32]) -> Result<ChunkOutput> {
        let text = self.transcribe(samples).map_err(|_| FLUID_RUN)?;
        let mut strict = b"fluid-v1\0".to_vec();
        strict.extend_from_slice(&(text.len() as u64).to_le_bytes());
        strict.extend_from_slice(text.as_bytes());
        Ok(ChunkOutput {
            strict,
            text,
            stage_ns: [0; 3],
        })
    }
}
