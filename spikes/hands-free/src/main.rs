//! Hands-free spike (VOIC-29 / MOI-1292). Throwaway.
//!
//! Shape of the shipped design, minus the app:
//!   mic callback  --(lock-free SPSC ring, no alloc, no block)-->  listener thread
//!   listener: Armed (pre-roll only, in memory) -> Listening (a voice, owner not confirmed; rolling 1 s checks)
//!             -> Take (owner confirmed) -> Armed (silence, or the owner stopped while others talk on)
//! Input is a 16 kHz mono WAV fed through the same callback in 10 ms chunks, as cpal would.
//! Output: JSON lines of events on stdout. No audio or text is written unless --takes-dir is given.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sherpa_rs::silero_vad::{SileroVad, SileroVadConfig};
use sherpa_rs::speaker_id::{EmbeddingExtractor, ExtractorConfig};

const SR: usize = 16_000;
const CALLBACK: usize = 160; // 10 ms
const WINDOW: usize = 512; // Silero window, 32 ms

struct Args {
    cmd: String,
    vad_model: String,
    spk_model: String,
    inputs: Vec<String>,
    enroll: Option<String>,
    out: Option<String>,
    threshold: f32,
    verify_secs: f32,
    preroll_secs: f32,
    end_silence_secs: f32,
    max_take_secs: f32,
    realtime: bool,
    gate: String,
    takes_dir: Option<String>,
    energy_floor: f32,
    gap_secs: f32,
    clip_secs: f32,
    dump_emb: bool,
    not_owner_secs: f32,
    step_secs: f32,
    lookback_secs: f32,
}

fn parse() -> Args {
    let mut a = Args {
        cmd: String::new(), vad_model: String::new(), spk_model: String::new(), inputs: vec![],
        enroll: None, out: None, threshold: 0.5, verify_secs: 1.0, preroll_secs: 1.0,
        end_silence_secs: 1.2, max_take_secs: 120.0, realtime: false, gate: "speaker".into(),
        takes_dir: None, energy_floor: 0.0, gap_secs: 0.0, clip_secs: 0.0, dump_emb: false, not_owner_secs: 2.5, step_secs: 1.0, lookback_secs: 0.0,
    };
    let mut it = std::env::args().skip(1);
    a.cmd = it.next().unwrap_or_default();
    while let Some(k) = it.next() {
        let mut v = || it.next().expect("missing value");
        match k.as_str() {
            "--vad" => a.vad_model = v(),
            "--spk" => a.spk_model = v(),
            "--in" => a.inputs.push(v()),
            "--enroll" => a.enroll = Some(v()),
            "--out" => a.out = Some(v()),
            "--threshold" => a.threshold = v().parse().unwrap(),
            "--verify" => a.verify_secs = v().parse().unwrap(),
            "--preroll" => a.preroll_secs = v().parse().unwrap(),
            "--end-silence" => a.end_silence_secs = v().parse().unwrap(),
            "--max-take" => a.max_take_secs = v().parse().unwrap(),
            "--gate" => a.gate = v(),
            "--takes-dir" => a.takes_dir = Some(v()),
            "--energy-floor" => a.energy_floor = v().parse().unwrap(),
            "--realtime" => a.realtime = true,
            "--dump-emb" => a.dump_emb = true,
            "--not-owner" => a.not_owner_secs = v().parse().unwrap(),
            "--step" => a.step_secs = v().parse().unwrap(),
            "--lookback" => a.lookback_secs = v().parse().unwrap(),
            "--gap" => a.gap_secs = v().parse().unwrap(),
            "--clip" => a.clip_secs = v().parse().unwrap(),
            "--list" => { for l in std::fs::read_to_string(v()).unwrap().lines() { if !l.is_empty() { a.inputs.push(l.to_string()); } } }
            _ => panic!("unknown arg {k}"),
        }
    }
    assert!(a.gate == "speaker" || a.gate == "vad", "--gate must be speaker or vad");
    a
}

/// 16 kHz mono only; anything else is skipped (None) so private inputs never need converting.
fn read_wav(path: &str) -> Option<Vec<f32>> {
    let mut r = hound::WavReader::open(path).ok()?;
    let spec = r.spec();
    if spec.sample_rate as usize != SR || spec.channels != 1 { return None; }
    Some(match spec.sample_format {
        hound::SampleFormat::Int => r.samples::<i16>().filter_map(|s| s.ok()).map(|s| s as f32 / 32768.0).collect(),
        hound::SampleFormat::Float => r.samples::<f32>().filter_map(|s| s.ok()).collect(),
    })
}

fn clipped(a: &Args, mut w: Vec<f32>) -> Vec<f32> {
    let n = (a.clip_secs * SR as f32) as usize;
    if n > 0 && w.len() > n { w.truncate(n); }
    w
}

fn cpu_secs() -> f64 {
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) };
    let t = |tv: libc::timeval| tv.tv_sec as f64 + tv.tv_usec as f64 / 1e6;
    t(u.ru_utime) + t(u.ru_stime)
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let (mut d, mut na, mut nb) = (0f32, 0f32, 0f32);
    for (x, y) in a.iter().zip(b) { d += x * y; na += x * x; nb += y * y; }
    d / (na.sqrt() * nb.sqrt() + 1e-9)
}

fn extractor(model: &str) -> EmbeddingExtractor {
    EmbeddingExtractor::new(ExtractorConfig { model: model.into(), provider: None, num_threads: Some(1), debug: false })
        .expect("speaker model")
}

// ---------------------------------------------------------------------------
// The real-time side. This is the only code that would run on the audio thread:
// one bounded copy into a pre-allocated ring; never allocates, locks or blocks.
// A full ring drops the chunk and counts it.
fn mic_callback(tx: &mut rtrb::Producer<f32>, data: &[f32], dropped: &AtomicU64) {
    match tx.write_chunk_uninit(data.len()) {
        Ok(chunk) => { chunk.fill_from_iter(data.iter().copied()); }
        Err(_) => { dropped.fetch_add(1, Ordering::Relaxed); }
    }
}

// ---------------------------------------------------------------------------
// The listener (normal thread). Keeps the pre-roll, at most pre-roll + check window (+ lookback) while
// checking, and the current take. (The simulation feeder reads each input WAV whole; a real mic does not.)
enum State {
    Armed,
    // Voice present, owner not confirmed yet. buf is bounded: the last pre-roll + check window only.
    Listening { buf: VecDeque<f32>, since_check: usize, checks: u32, onset: usize },
    // Owner confirmed. Ends on VAD silence, or when the owner has not been heard for not_owner_secs
    // (someone else or a TV keeps talking), or at max_take_secs.
    Take { start: usize, buf: Vec<f32>, silent: usize, since_check: usize, last_owner: usize },
}

struct Listener {
    vad: SileroVad,
    spk: Option<EmbeddingExtractor>,
    owner: Vec<f32>,
    a: Arc<Args>,
    state: State,
    preroll: VecDeque<f32>,
    pos: usize, // samples seen
    was_speech: bool,
    take_count: usize,
    emb_ms: f64,
    checks_total: u64,
}

fn emit(line: String) { println!("{line}"); }

impl Listener {
    fn t(&self, s: usize) -> f64 { s as f64 / SR as f64 }

    fn check(&mut self, audio: Vec<f32>) -> (f32, Option<Vec<f32>>) {
        let c0 = Instant::now();
        let emb = self.spk.as_mut().unwrap().compute_speaker_embedding(audio, SR as u32).ok();
        self.emb_ms += c0.elapsed().as_secs_f64() * 1000.0;
        self.checks_total += 1;
        let score = match &emb { Some(e) if !self.owner.is_empty() => cosine(e, &self.owner), _ => -1.0 };
        (score, emb)
    }

    fn dump(&self, emb: &Option<Vec<f32>>) -> String {
        match (emb, self.a.dump_emb) {
            (Some(e), true) => format!(r#","emb":[{}]"#, e.iter().map(|x| format!("{x:.5}")).collect::<Vec<_>>().join(",")),
            _ => String::new(),
        }
    }

    fn window(&mut self, w: &[f32]) {
        let start_pos = self.pos;
        self.pos += w.len();
        let rms = (w.iter().map(|x| x * x).sum::<f32>() / w.len() as f32).sqrt();
        let gated = self.a.energy_floor > 0.0 && rms < self.a.energy_floor && matches!(self.state, State::Armed);
        let speech = if gated { false } else {
            self.vad.accept_waveform(w.to_vec());
            while !self.vad.is_empty() { self.vad.pop(); }
            self.vad.is_speech()
        };
        let onset_edge = speech && !self.was_speech;
        let offset_edge = !speech && self.was_speech;
        self.was_speech = speech;

        let preroll_cap = (self.a.preroll_secs * SR as f32) as usize;
        let win = (self.a.verify_secs * SR as f32) as usize; // speaker check window
        let step = (self.a.step_secs * SR as f32) as usize; // re-check cadence while a voice is present
        let lookback = (self.a.lookback_secs * SR as f32) as usize; // extra audio kept while Listening
        let end_sil = (self.a.end_silence_secs * SR as f32) as usize;
        let max_take = (self.a.max_take_secs * SR as f32) as usize;
        let not_owner = (self.a.not_owner_secs * SR as f32) as usize;
        let speaker_gate = self.a.gate == "speaker";

        let state = std::mem::replace(&mut self.state, State::Armed);
        self.state = match state {
            State::Armed => {
                if onset_edge {
                    // VAD reports speech min_speech_duration late: the pre-roll holds those samples.
                    let mut buf: VecDeque<f32> = VecDeque::with_capacity(preroll_cap + win + lookback + WINDOW);
                    buf.extend(self.preroll.iter());
                    buf.extend(w.iter());
                    let onset = start_pos.saturating_sub(self.preroll.len());
                    emit(format!(r#"{{"ev":"onset","t":{:.3},"audio_from":{:.3}}}"#, self.t(start_pos), self.t(onset)));
                    if !speaker_gate {
                        emit(format!(r#"{{"ev":"take_start","t":{:.3},"audio_from":{:.3},"score":null}}"#, self.t(self.pos), self.t(onset)));
                        State::Take { start: onset, buf: buf.into(), silent: 0, since_check: 0, last_owner: self.pos }
                    } else {
                        State::Listening { buf, since_check: 0, checks: 0, onset }
                    }
                } else { State::Armed }
            }
            State::Listening { mut buf, since_check, checks, onset } => {
                buf.extend(w.iter());
                while buf.len() > preroll_cap + win + lookback { buf.pop_front(); }
                let since_check = since_check + w.len();
                let first = checks == 0 && since_check + preroll_cap >= preroll_cap + win;
                let due = (checks == 0 && first) || (checks > 0 && since_check >= step);
                if offset_edge && checks == 0 && buf.len() >= preroll_cap + SR / 2 {
                    // a short phrase that ended before a full window: check what there is
                    let audio: Vec<f32> = buf.iter().copied().collect();
                    let (score, emb) = self.check(audio);
                    let d = self.dump(&emb);
                    emit(format!(r#"{{"ev":"verify","t":{:.3},"audio_from":{:.3},"score":{:.4},"check":0{}}}"#, self.t(self.pos), self.t(self.pos - buf.len()), score, d));
                    if score >= self.a.threshold {
                        let start = self.pos - buf.len();
                        emit(format!(r#"{{"ev":"take_start","t":{:.3},"audio_from":{:.3},"score":{:.4}}}"#, self.t(self.pos), self.t(start), score));
                        State::Take { start, buf: buf.into(), silent: 0, since_check: 0, last_owner: self.pos }
                    } else { State::Armed }
                } else if !speech && offset_edge {
                    State::Armed
                } else if due {
                    let n = buf.len().min(win + if checks == 0 { preroll_cap } else { 0 });
                    let audio: Vec<f32> = buf.iter().skip(buf.len() - n).copied().collect();
                    let (score, emb) = self.check(audio);
                    let d = self.dump(&emb);
                    emit(format!(r#"{{"ev":"verify","t":{:.3},"audio_from":{:.3},"score":{:.4},"check":{}{}}}"#, self.t(self.pos), self.t(if checks == 0 { onset } else { self.pos - n }), score, checks, d));
                    if score >= self.a.threshold {
                        // keep the pre-roll before the window that matched, so the owner's first word is in
                        let start = self.pos - buf.len();
                        emit(format!(r#"{{"ev":"take_start","t":{:.3},"audio_from":{:.3},"score":{:.4}}}"#, self.t(self.pos), self.t(start), score));
                        State::Take { start, buf: buf.into(), silent: 0, since_check: 0, last_owner: self.pos }
                    } else {
                        State::Listening { buf, since_check: 0, checks: checks + 1, onset }
                    }
                } else { State::Listening { buf, since_check, checks, onset } }
            }
            State::Take { start, mut buf, silent, since_check, mut last_owner } => {
                buf.extend_from_slice(w);
                let silent = if speech { 0 } else { silent + w.len() };
                let mut since_check = since_check + w.len();
                if speaker_gate && speech && since_check >= step && buf.len() >= win {
                    since_check = 0;
                    let audio = buf[buf.len() - win..].to_vec();
                    let (score, _) = self.check(audio);
                    if score >= self.a.threshold - 0.1 { last_owner = self.pos; }
                }
                let gone = speaker_gate && self.pos - last_owner >= not_owner;
                if silent >= end_sil || gone || buf.len() >= max_take {
                    let why = if silent >= end_sil { "silence" } else if gone { "not_owner" } else { "max" };
                    emit(format!(r#"{{"ev":"take_end","t":{:.3},"audio_from":{:.3},"secs":{:.2},"why":"{}"}}"#, self.t(self.pos), self.t(start), buf.len() as f64 / SR as f64, why));
                    if let Some(dir) = &self.a.takes_dir {
                        self.take_count += 1;
                        let spec = hound::WavSpec { channels: 1, sample_rate: SR as u32, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
                        let mut wr = hound::WavWriter::create(format!("{dir}/take-{:03}.wav", self.take_count), spec).unwrap();
                        for s in &buf { wr.write_sample((s.clamp(-1.0, 1.0) * 32767.0) as i16).unwrap(); }
                        wr.finalize().unwrap();
                    }
                    if speech {
                        // others still talking: keep checking for the owner instead of waiting for silence
                        let keep: VecDeque<f32> = buf[buf.len().saturating_sub(preroll_cap + win)..].iter().copied().collect();
                        State::Listening { buf: keep, since_check: 0, checks: 1, onset: self.pos }
                    } else { State::Armed }
                } else { State::Take { start, buf, silent, since_check, last_owner } }
            }
        };

        // Pre-roll: a fixed-size in-memory ring, overwritten; never written anywhere.
        if preroll_cap > 0 { for &s in w { if self.preroll.len() == preroll_cap { self.preroll.pop_front(); } self.preroll.push_back(s); } }
    }
}

fn enroll(a: &Args) {
    let mut ex = extractor(&a.spk_model);
    let mut sum: Vec<f32> = vec![];
    for p in &a.inputs {
        let Some(w) = read_wav(p) else { continue };
        let e = ex.compute_speaker_embedding(clipped(a, w), SR as u32).expect("embedding");
        let n = e.iter().map(|x| x * x).sum::<f32>().sqrt();
        if sum.is_empty() { sum = vec![0.0; e.len()]; }
        for (s, x) in sum.iter_mut().zip(&e) { *s += x / n; }
    }
    let line = sum.iter().map(|x| format!("{x:.6}")).collect::<Vec<_>>().join(",");
    std::fs::write(a.out.as_ref().expect("--out"), line).unwrap();
    eprintln!("enrolled from {} clips", a.inputs.len());
}

// Score whole clips against an enrolment (no streaming), for EER-style checks.
fn score(a: &Args) {
    let mut ex = extractor(&a.spk_model);
    let owner: Vec<f32> = std::fs::read_to_string(a.enroll.as_ref().unwrap()).unwrap().split(',').map(|x| x.parse().unwrap()).collect();
    for (i, p) in a.inputs.iter().enumerate() {
        let Some(w) = read_wav(p) else { continue };
        let e = ex.compute_speaker_embedding(clipped(a, w), SR as u32).expect("embedding");
        println!("{i}\t{:.4}", cosine(&e, &owner));
    }
}

fn run(a: Arc<Args>) {
    let owner: Vec<f32> = match &a.enroll {
        Some(p) => std::fs::read_to_string(p).unwrap().split(',').map(|x| x.parse().unwrap()).collect(),
        None => vec![],
    };
    let vad = SileroVad::new(SileroVadConfig {
        model: a.vad_model.clone(), min_silence_duration: 0.25, min_speech_duration: 0.25,
        max_speech_duration: 30.0, threshold: 0.5, sample_rate: SR as u32, window_size: WINDOW as i32,
        provider: None, num_threads: Some(1), debug: false,
    }, 60.0).expect("vad");
    let spk = if a.gate == "speaker" { Some(extractor(&a.spk_model)) } else { None };

    let (mut tx, mut rx) = rtrb::RingBuffer::<f32>::new(SR * 4);
    let dropped = Arc::new(AtomicU64::new(0));
    let done = Arc::new(AtomicBool::new(false));

    // "Device": feeds each input file through the callback in 10 ms chunks.
    let feeder = {
        let a = a.clone(); let dropped = dropped.clone(); let done = done.clone();
        std::thread::spawn(move || {
            let tick = Duration::from_millis(10);
            let mut next = Instant::now();
            let gap = vec![0f32; (a.gap_secs * SR as f32) as usize];
            let mut fed = 0usize;
            for (i, p) in a.inputs.iter().enumerate() {
                let Some(audio) = read_wav(p) else { emit(format!(r#"{{"ev":"skip","i":{i}}}"#)); continue };
                emit(format!(r#"{{"ev":"file","i":{i},"t":{:.3},"secs":{:.3}}}"#, fed as f64 / SR as f64, audio.len() as f64 / SR as f64));
                fed += audio.len() + gap.len();
                for chunk in audio.chunks(CALLBACK).chain(gap.chunks(CALLBACK)) {
                    if a.realtime { next += tick; if let Some(d) = next.checked_duration_since(Instant::now()) { std::thread::sleep(d); } }
                    else { while tx.slots() < chunk.len() { std::thread::yield_now(); } }
                    mic_callback(&mut tx, chunk, &dropped);
                }
            }
            done.store(true, Ordering::Release);
        })
    };

    let mut l = Listener { vad, spk, owner, a: a.clone(), state: State::Armed, preroll: VecDeque::with_capacity(SR * 2), pos: 0, was_speech: false, take_count: 0, emb_ms: 0.0, checks_total: 0 };
    let cpu0 = cpu_secs();
    let wall0 = Instant::now();
    let mut w = vec![0f32; WINDOW];
    loop {
        if rx.slots() >= WINDOW {
            let chunk = rx.read_chunk(WINDOW).unwrap();
            let (x, y) = chunk.as_slices();
            w[..x.len()].copy_from_slice(x);
            w[x.len()..].copy_from_slice(y);
            chunk.commit_all();
            l.window(&w.clone());
        } else if done.load(Ordering::Acquire) && rx.slots() < WINDOW {
            break;
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    feeder.join().unwrap();
    if let State::Take { start, buf, .. } = &l.state {
        emit(format!(r#"{{"ev":"take_end","t":{:.3},"audio_from":{:.3},"secs":{:.2},"why":"eof"}}"#, l.t(l.pos), l.t(*start), buf.len() as f64 / SR as f64));
    }
    let audio_secs = l.pos as f64 / SR as f64;
    let cpu = cpu_secs() - cpu0;
    emit(format!(r#"{{"ev":"summary","audio_secs":{:.1},"cpu_secs":{:.2},"cpu_pct_of_one_core_at_realtime":{:.2},"wall_secs":{:.1},"dropped_chunks":{},"embedding_ms_total":{:.0},"checks":{}}}"#,
        audio_secs, cpu, 100.0 * cpu / audio_secs, wall0.elapsed().as_secs_f64(), dropped.load(Ordering::Relaxed), l.emb_ms, l.checks_total));
}

fn main() {
    let a = parse();
    match a.cmd.as_str() {
        "enroll" => enroll(&a),
        "score" => score(&a),
        "run" => run(Arc::new(a)),
        _ => eprintln!("usage: hands-free-spike enroll|score|run --vad m --spk m --in a.wav ..."),
    }
}
