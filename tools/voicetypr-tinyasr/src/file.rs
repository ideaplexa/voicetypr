//! A finished recording: only the full-context pass, piece by piece, fed in chunks.
//!
//! Audio is fed via [`Transcription::push`] in arbitrary chunks (and ended with [`Transcription::finish`]). Silero VAD
//! runs incrementally as audio arrives, and already-decoded audio is drained behind a sliding window so long
//! recordings (tens of minutes or hours) use constant RAM (~2–3 MiB). Each piece runs from the end of the last one to
//! the end of the sentence: a pause where the end-of-turn head says the speaker has finished (asked at 0.24 s into
//! each pause, as live), or 3 s of silence; at most 20 s. It is decoded with the live session's pause compression and
//! left context (a piece the head ended: from the encoder output the head read, `next_here`); a piece cut at 20 s
//! keeps its words up to the last . ? ! (else up to its longest pause) and the rest is decoded again with the next
//! piece, as the live session does.

use alloc::string::String;
use alloc::vec::Vec;

use crate::model::Token;

use crate::session::{CAP, FR, SR, close_eof_word, compress, longest_pause};
use crate::text::{W, balance_quotes, cap, heard_until, is_end, show_quotes, spans, units, words};
use crate::vad::{CHUNK, VadState};
use crate::{Models, Word};

/// Frames of silence that end a sentence.
const LONG: usize = 75;
/// Maximum left context frames a subsequent piece may request (4 s).
const MAX_CTX: usize = (4 * SR / FR) as usize;
/// Leading 40 ms zero-frames (200 ms = 3,200 samples) prepended before VAD/decode so 0 ms-onset
/// push-to-talk utterances give Silero VAD's LSTM and the conv front-end a clean silence baseline.
const ONSET_PAD_FRAMES: usize = 5;

/// Recognition of a recording fed in chunks; pull decoded pieces with [`Self::next`] (or `Iterator`).
pub struct Transcription<'m> {
    m: &'m Models,
    audio: Vec<f32>, // sliding window from `base_frame * FR` onward (may end with a partial frame before `finish`)
    vf: Vec<bool>,   // speech flags per frame from `base_frame` onward (as far as needed; see `heard_to`)
    base_frame: usize,
    lead_frames: usize,   // internal leading silence frames prepended on first non-empty push
    total_samples: usize, // total caller samples pushed so far (excluding leading/trailing zero-padding)
    audio_eof: bool,      // true after `finish()`
    vad: VadState,        // where the VAD is: its state, whether it's in speech, the global samples it has heard
    vad_in: bool,
    vad_done: usize,
    lang: usize, // its place among the model's languages
    beam: usize,
    open0: usize,        // global frame where the next piece starts
    ctx: usize,          // frames of left context for it
    eou_tried_to: usize, // global frame up to which EOU was already checked for the current `open0`
    ended: bool,
    last_end: f64, // end of the last word given out (s)
    para: crate::tinypar::ParaState,
    pending: alloc::collections::VecDeque<Vec<Word>>, // multi-piece lookahead (~4 pieces) when tinypar is bound
    ctx_graph: Option<crate::context::ContextGraph>, // context biasing
    eof: bool,
}

impl<'m> Transcription<'m> {
    /// Start a chunked full-context transcription. Feed 16 kHz mono audio with [`Self::push`], call [`Self::finish`]
    /// at end-of-audio, and pull decoded pieces via [`Iterator::next`].
    /// `lang`: the one language to recognize in, as for [`crate::Session::new`] (a list is an error: choose with
    /// [`crate::lid::Model::detect`] first).
    /// `beam`: beam width of the decoding ([`crate::DEFAULT_BEAM`]; 1: greedy, fastest).
    pub fn new(m: &'m Models, lang: &str, beam: usize) -> Result<Transcription<'m>, String> {
        let lang = m.one_lang(lang)?;
        Ok(Transcription {
            m, audio: Vec::new(), vf: Vec::new(), base_frame: 0, lead_frames: 0, total_samples: 0, audio_eof: false,
            vad: VadState::new(), vad_in: false, vad_done: 0,
            lang, beam: beam.max(1), open0: 0, ctx: 0, eou_tried_to: 0, ended: true, last_end: 0.0,
            para: crate::tinypar::ParaState::new(), pending: alloc::collections::VecDeque::new(),
            ctx_graph: None, eof: false,
        })
    }

    /// Bias beam search toward rare / OOV words automatically extracted from prioritized raw text sources
    /// `(text, weight)` (e.g. chat title = 2.0, video caption = 1.3, chat description/bio = 1.0).
    /// Common words that the model already knows as a single BPE token are filtered out automatically.
    /// Pass `score <= 0.0` for [`crate::DEFAULT_CONTEXT_SCORE`], or empty `sources` to clear biasing.
    pub fn set_context(&mut self, sources: &[(&str, f32)], score: f32) {
        if sources.is_empty() || sources.iter().all(|(s, w)| s.trim().is_empty() || *w <= 0.0) {
            self.ctx_graph = None;
            return;
        }
        self.ctx_graph = self.m.asr.build_context(self.lang, sources, score);
    }

    /// Bias beam search toward explicit hotword phrases. Pass empty `phrases` to clear biasing.
    pub fn set_context_phrases(&mut self, phrases: &[&str], score: f32) {
        if phrases.is_empty() {
            self.ctx_graph = None;
            return;
        }
        self.ctx_graph = self.m.asr.build_context_phrases(self.lang, phrases, score);
    }

    /// Append a chunk of 16 kHz mono f32 samples. Ignored after [`Self::finish`].
    pub fn push(&mut self, pcm: &[f32]) {
        if self.audio_eof || pcm.is_empty() {
            return;
        }
        if self.total_samples == 0 && self.audio.is_empty() {
            self.audio.resize(ONSET_PAD_FRAMES * FR as usize, 0.0);
            self.lead_frames = ONSET_PAD_FRAMES;
            self.last_end = (ONSET_PAD_FRAMES as i64 * FR) as f64 / SR as f64;
        }
        self.audio.extend_from_slice(pcm);
        self.total_samples += pcm.len();
    }

    /// Mark end-of-audio: pads any trailing partial 40 ms frame with zeros and allows remaining pieces to flush.
    pub fn finish(&mut self) {
        if self.audio_eof {
            return;
        }
        self.audio_eof = true;
        let rem = self.audio.len() % FR as usize;
        if rem != 0 {
            self.audio.resize(self.audio.len() + (FR as usize - rem), 0.0);
        }
    }

    /// Global count of complete 40 ms frames available so far.
    #[inline]
    fn total_frames(&self) -> usize {
        self.base_frame + self.audio.len() / FR as usize
    }

    #[inline]
    fn audio_slice(&self, f0: usize, f1: usize) -> &[f32] {
        let s = f0.saturating_sub(self.base_frame) * FR as usize;
        let e = (f1.saturating_sub(self.base_frame) * FR as usize).min(self.audio.len());
        &self.audio[s.min(e)..e]
    }

    #[inline]
    fn vf_slice(&self, f0: usize, f1: usize) -> &[bool] {
        let s = f0.saturating_sub(self.base_frame);
        let e = f1.saturating_sub(self.base_frame).min(self.vf.len());
        &self.vf[s.min(e)..e]
    }

    #[inline]
    fn vf_at(&self, f: usize) -> bool {
        f.checked_sub(self.base_frame).and_then(|i| self.vf.get(i).copied()).unwrap_or(false)
    }

    /// Drop audio and VAD flags behind the active sliding window, always keeping at least
    /// `MAX_CTX` (4 s) before `open0` so a subsequent cut requesting 4 s of left context never underflows.
    fn drain_old(&mut self) {
        let keep = self.open0.saturating_sub(self.ctx.max(MAX_CTX)).min(self.vad_done / FR as usize);
        if keep > self.base_frame {
            let drop_f = (keep - self.base_frame).min(self.vf.len()).min(self.audio.len() / FR as usize);
            if drop_f > 0 {
                self.audio.drain(..drop_f * FR as usize);
                self.vf.drain(..drop_f);
                self.base_frame += drop_f;
            }
        }
    }

    /// The speech flags (per 40 ms frame, from p > vad_on until p <= vad_off, as live) up to global frame `to`:
    /// the VAD goes on from where it stopped, so they are the same as heard all at once, and a long recording's first
    /// piece doesn't wait for all of it to be heard.
    fn heard_to(&mut self, to: usize) {
        let to = to.min(self.total_frames());
        let (vad_on, vad_off) = (self.m.asr.vad_on, self.m.asr.vad_off);
        let base_samp = self.base_frame * FR as usize;
        for f in self.base_frame + self.vf.len()..to {
            let end = (f + 1) * FR as usize;
            while self.vad_done + CHUNK <= end {
                let off = self.vad_done.saturating_sub(base_samp);
                let Some(chunk) = self.audio.get(off..off + CHUNK) else {
                    break;
                };
                let p = self.m.vad.chunk(&mut self.vad, chunk);
                self.vad_in = p > vad_on || (self.vad_in && p > vad_off);
                self.vad_done += CHUNK;
            }
            self.vf.push(self.vad_in);
        }
    }

    /// The first global frame of speech from `from` on, if any (heard as far as available).
    fn speech_from(&mut self, from: usize) -> Option<usize> {
        const STEP: usize = 250; // 10 s heard at a time
        let n = self.total_frames();
        let mut i = from;
        while i < n {
            self.heard_to(i + STEP);
            let end = self.base_frame + self.vf.len();
            if let Some(f) = (i..end).find(|&f| self.vf_at(f)) {
                return Some(f);
            }
            i = end;
        }
        None
    }

    /// The transcription's language: the model's own code for the one given.
    pub fn lang(&self) -> &str {
        self.m.code(self.lang)
    }

    /// Audio length fed so far (s), computed from exact caller sample count.
    pub fn duration(&self) -> f32 {
        self.total_samples as f32 / SR as f32
    }

    /// Where the next piece starts (s): progress, clamped to [`Self::duration`].
    pub fn position(&self) -> f32 {
        let pos = (self.open0.saturating_sub(self.lead_frames) as i64 * FR) as f32 / SR as f32;
        pos.min(self.duration())
    }

    /// The words out, timed by [`spans`] from the last word given out and clamped to `[0, self.duration()]`.
    fn out(&mut self, ws: &[W]) -> Vec<Word> {
        let vf = &self.vf;
        let base = self.base_frame;
        let ws = units(ws.to_vec(), self.m.asr.langs[self.lang].units); // Khmer syllables, Chinese characters
        let sp = spans(&ws, self.last_end, |f| usize::try_from(f).ok().and_then(|i| i.checked_sub(base)).and_then(|i| vf.get(i).copied()));
        if let Some(&(_, e)) = sp.last() {
            self.last_end = e as f64;
        }
        let dur = self.duration();
        let lead_s = (self.lead_frames as i64 * FR) as f32 / SR as f32;
        ws.into_iter()
            .zip(sp)
            .map(|(w, (start, end))| {
                let s = (start - lead_s).clamp(0.0, dur);
                let e = (end - lead_s).clamp(s, dur);
                Word { text: show_quotes(w.w, &self.m.asr.langs[self.lang]), start: s, end: e, join: w.join }
            })
            .collect()
    }
}

impl Iterator for Transcription<'_> {
    type Item = Vec<Word>;

    fn next(&mut self) -> Option<Vec<Word>> {
        let m = self.m;
        if let Some(ref para) = m.para {
            if self.pending.is_empty() && !self.eof {
                match m.with_threads(|| self.next_here()) {
                    Some(w) => self.pending.push_back(w),
                    None => {
                        if self.audio_eof {
                            self.eof = true;
                        } else {
                            return None;
                        }
                    }
                }
            }
            // a piece tinypar asks nothing about (a recording's first ~300 characters…) reads no lookahead: it's out
            // at once, the same as after the pieces below are decoded
            let ready = self.pending.front().is_some_and(|w| !self.para.reads_lookahead(w));
            // Buffer up to 4 upcoming pieces (~10-16 sentences) so tinypar has rich bidirectional future context!
            while !ready && !self.eof && self.pending.len() < 5 {
                match m.with_threads(|| self.next_here()) {
                    Some(w) => self.pending.push_back(w),
                    None => {
                        if self.audio_eof {
                            self.eof = true;
                        } else {
                            return None;
                        }
                    }
                }
            }
            let cur_w = self.pending.pop_front()?;
            let mut la_words = Vec::new();
            for pw in &self.pending {
                la_words.extend_from_slice(pw);
            }
            let la_sents = crate::tinypar::ParaState::split_texts(&la_words);
            return Some(self.para.format_piece(para, cur_w, &la_sents, m.code(self.lang)));
        }
        m.with_threads(|| self.next_here())
    }
}

impl Transcription<'_> {
    fn next_here(&mut self) -> Option<Vec<Word>> {
        let n = self.total_frames();
        let tail_pad = (SR / FR) as usize;
        // when the end-of-turn head ends the sentence, the piece is decoded from the encoder output the
        // head has just read: one encoder pass, not two. That audio ends 0.24 s into the pause, with no silence added
        // (the head needs it so: with 0.8 s more silence heard, its P falls from ~0.95 to ~0.4); the words come out
        // the same or better (FLEURS, LibriSpeech, Golos, VOA: WER within +-0.3 of decoding the piece again with the
        // silence added, no last words lost)
        let share = self.m.asr.has_head();
        loop {
            let Some(first) = self.speech_from(self.open0) else {
                if !self.audio_eof && self.ctx == 0 {
                    // Discard pure silence behind `open0` so long silent stretches don't grow the buffer,
                    // while retaining `ONSET_PAD_FRAMES` (200 ms) of leading silence before upcoming speech
                    // even when callers poll `next()` after a tiny initial chunk.
                    self.open0 = n.saturating_sub(ONSET_PAD_FRAMES);
                    self.eou_tried_to = 0;
                    self.drain_old();
                }
                return None;
            };
            // the piece: up to 3 s of silence, at most CAP of audio from its first speech
            let cap_end = first + (CAP / FR) as usize;
            // its flags, the 0.24 s looked into after it, and some for the words' times (see `out`)
            self.heard_to(cap_end + 6 + tail_pad);
            let (mut b, mut quiet, mut eou) = (first, 0, false);
            let mut pre = None; // the frame map and encoder output the head read
            let mut heard = None; // and where its audio stops (s)
            while b < n && b < cap_end && quiet < LONG {
                quiet = if self.vf_at(b) { 0 } else { quiet + 1 };
                b += 1;
                // 0.24 s into a pause: has the speaker finished? (the turn so far, <= 30 s; ended at 0.48 s of silence)
                if quiet == 6 && self.m.asr.has_head() {
                    if !self.audio_eof && b + 6 + tail_pad > n {
                        // Need 0.24 s to confirm the pause + 1.0 s lookahead for `spans` before running EOU.
                        return None;
                    }
                    let trailing_eof_silence = self.audio_eof && n <= cap_end && !self.vf_slice(b, n).iter().any(|&v| v);
                    if !trailing_eof_silence && b > self.eou_tried_to && self.vf_slice(b, (b + 6).min(n)).iter().all(|v| !v) {
                        self.eou_tried_to = b;
                        let p = if share && self.ctx == 0 {
                            // the turn as a decoding hears it (long silences cut), up to this point of the pause
                            let (mut x, map) = compress(self.audio_slice(self.open0, b), self.vf_slice(self.open0, b), self.open0 as i64);
                            x.truncate(map.len() * FR as usize);
                            let e = self.m.asr.encode_audio(&x, self.lang);
                            let p = e.as_ref().and_then(|(enc, te)| self.m.asr.head_on(enc, *te, self.lang).1);
                            if p.is_some_and(|p| p > 0.5) {
                                pre = e.map(|e| (map, e));
                                heard = Some((b as i64 * FR) as f64 / SR as f64);
                            }
                            p
                        } else {
                            let from = self.open0.max(b.saturating_sub(750));
                            self.m.eou(self.audio_slice(from, b), self.lang)
                        };
                        if p.is_some_and(|p| p > 0.5) {
                            b = (b + 6).min(n);
                            eou = true;
                            break;
                        }
                    }
                }
            }
            let end = eou || quiet >= LONG; // the sentence is over: a dot if the model wrote none
            if !self.audio_eof {
                // Before EOF, wait until the piece reaches a boundary (EOU, 3 s silence, or 20 s cap)
                // plus 1 s of VAD lookahead for `spans`.
                if (!end && b < cap_end) || b + tail_pad > n {
                    return None;
                }
            }
            let full = !end && b >= cap_end && (b < n || !self.audio_eof); // cut short: more speech may follow
            let last = !end && self.audio_eof && b >= n; // the audio ends inside the sentence
            let a = self.open0.saturating_sub(self.ctx).max(self.base_frame);
            let cg = self.ctx_graph.as_ref();
            let (tk, map) = match pre {
                Some((map, (enc, te))) => (self.m.asr.search(&enc, te, self.lang, self.beam, false, cg), map),
                None => {
                    let (x, map) = compress(self.audio_slice(a, b), self.vf_slice(a, b), a as i64);
                    (self.m.asr.full(&x, self.lang, self.beam, false, cg), map)
                }
            };
            let tk: Vec<Token> = if map.is_empty() {
                Vec::new()
            } else {
                tk.iter().map(|t| Token { frame: map[(t.frame as usize).min(map.len() - 1)] as u32, ..*t }).collect()
            };
            // the left context's own words are dropped
            let o0 = (self.open0 as i64 * FR) as f64 / SR as f64 - 0.02;
            let mut ws: Vec<W> = words(&self.m.asr.pieces, &tk, 0.0).into_iter().filter(|w| w.t >= o0).collect();
            if let (Some(t), Some(w)) = (heard, ws.last_mut()) {
                heard_until(w, t);
            }
            let (keep, next, ctx) = if !full || ws.len() < 2 {
                // a sentence end or the end of the audio
                if end {
                    if let Some(last) = ws.last_mut() {
                        last.w = close_eof_word(&last.w, &self.m.asr.langs[self.lang]);
                    }
                } else if last {
                    // Finished recording / dictation take: ensure clean terminal punctuation without
                    // re-encoding the entire clip a second time or corrupting '.' into '...'.
                    if let Some(last_w) = ws.last_mut() {
                        last_w.w = close_eof_word(&last_w.w, &self.m.asr.langs[self.lang]);
                    }
                }
                (ws.len(), b, 0)
            } else if let Some(j) = (0..ws.len() - 1).rev().find(|&j| is_end(&ws[j].w, &self.m.asr.langs[self.lang])) {
                (j + 1, cut(&ws, j), (SR / FR) as usize)
            } else {
                let j = longest_pause(&ws).unwrap_or(ws.len() - 2);
                (j + 1, cut(&ws, j), (4 * SR / FR) as usize)
            };
            let next = next.max(self.open0 + 1);
            ws.truncate(keep);
            if ws.is_empty() {
                self.open0 = next;
                self.ctx = ctx;
                self.eou_tried_to = 0;
                self.drain_old();
                continue;
            }
            let ended = is_end(&ws[ws.len() - 1].w, &self.m.asr.langs[self.lang]);
            if self.ended {
                ws[0].w = cap(&ws[0].w);
            }
            let out = self.out(&balance_quotes(ws));
            self.open0 = next;
            self.ctx = ctx;
            self.eou_tried_to = 0;
            self.drain_old();
            self.ended = ended;
            return Some(out);
        }
    }
}

/// Frame halfway between word j and j + 1.
fn cut(ws: &[W], j: usize) -> usize {
    ((ws[j].te + ws[j + 1].t) / 2.0 / 0.04 + 0.5) as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{LangInfo, Model, test_synthetic_zapformer_tzf};
    use crate::vad::Vad;

    fn synthetic_headless_models(vad_out_b: f32) -> Models {
        Models {
            asr: Model::from_bytes(&test_synthetic_zapformer_tzf()).expect("synthetic zapformer"),
            vad: Vad::test_dummy(vad_out_b),
            para: None,
            #[cfg(feature = "std")]
            exec: None,
        }
    }

    #[test]
    fn headless_eou_short_circuits_and_eof_never_corrupts_period_to_ellipsis() {
        let models = synthetic_headless_models(5.0);
        assert!(!models.asr.has_head());
        let audio = vec![0.1f32; 16_000];
        assert_eq!(models.eou(&audio, 0), None);

        // Directly exercise the real production `close_eof_word` helper:
        // existing '.' / '?' / '!' stay intact (never rewritten to '...'), unpunctuated words get '.', and Khmer stays unpunctuated.
        let en = LangInfo::new("en");
        let bn = LangInfo { full_stop: '।', ends: "।?!".into(), ..LangInfo::new("bn") };
        let km = LangInfo { full_stop: '។', ..LangInfo::new("km") };

        assert_eq!(close_eof_word("matter.", &en), "matter.");
        assert_eq!(close_eof_word("Yes.", &en), "Yes.");
        assert_eq!(close_eof_word("status", &en), "status.");
        assert_eq!(close_eof_word("really?", &en), "really?");
        assert_eq!(close_eof_word("বলব", &bn), "বলব।");
        assert_eq!(close_eof_word("বলব।", &bn), "বলব।");
        assert_eq!(close_eof_word("ទៅ", &km), "ទៅ");
    }

    #[test]
    fn onset_200ms_padding_exact_duration_clamping_and_small_chunk_parity() {
        let models = synthetic_headless_models(5.0);
        let mut tr = Transcription::new(&models, "en", 2).expect("new transcription");

        // Empty push must not allocate onset padding or report non-zero duration.
        tr.push(&[]);
        assert_eq!(tr.lead_frames, 0);
        assert_eq!(tr.duration(), 0.0);
        assert_eq!(tr.position(), 0.0);

        // Non-frame-aligned caller clip (12,100 samples = 0.75625 s, not rounded up to 40 ms!):
        let tight_clip: Vec<f32> = (0..12_100).map(|i| (i as f32 * 0.04).sin() * 0.3).collect();
        tr.push(&tight_clip);
        assert_eq!(tr.lead_frames, ONSET_PAD_FRAMES);
        assert_eq!(tr.audio.len(), ONSET_PAD_FRAMES * FR as usize + 12_100);
        assert!(tr.audio[..ONSET_PAD_FRAMES * FR as usize].iter().all(|&s| s == 0.0));
        let want_dur = 12_100.0 / 16_000.0;
        assert!((tr.duration() - want_dur).abs() < 1e-6);
        assert_eq!(tr.position(), 0.0);

        // Word whose padded end exceeds `total_samples` due to 40 ms trailing frame zero-pad is clamped to `duration()`.
        tr.finish();
        assert!((tr.duration() - want_dur).abs() < 1e-6, "finish() must not round duration() up to 40 ms");
        tr.heard_to(tr.total_frames());
        let timed = tr.out(&[W { w: "Status.".into(), t: 0.20, te: 1.40, tw: 1.40, ..W::default() }]);
        assert_eq!(timed.len(), 1);
        assert!(timed[0].start >= 0.0 && timed[0].start < 0.05);
        assert!(timed[0].end <= want_dur && (timed[0].end - want_dur).abs() < 1e-5);

        // Small-chunk incremental polling (pushing 100 samples at a time and polling `next()` on every chunk,
        // including a silent initial chunk via a silence-VAD model) retains the 5-frame onset pad and matches one-shot!
        let silent_models = synthetic_headless_models(-5.0);
        let mut tr_poll = Transcription::new(&silent_models, "en", 1).expect("poll silent");
        tr_poll.push(&[0.0f32; 100]); // tiny first chunk -> total buffered = 3,300 samples = 5 silent frames
        assert_eq!(tr_poll.next(), None);
        assert_eq!(
            tr_poll.open0, 0,
            "polling after a tiny initial chunk must retain all 5 onset-pad frames"
        );

        let mut one_shot = Transcription::new(&models, "en", 1).expect("one_shot");
        one_shot.push(&tight_clip);
        one_shot.finish();
        let want_words: Vec<Word> = one_shot.flatten().collect();

        let mut chunked = Transcription::new(&models, "en", 1).expect("chunked");
        let mut got_words: Vec<Word> = Vec::new();
        for ch in tight_clip.chunks(100) {
            chunked.push(ch);
            for ws in chunked.by_ref() {
                got_words.extend(ws);
            }
        }
        chunked.finish();
        for ws in chunked.by_ref() {
            got_words.extend(ws);
        }
        assert_eq!(got_words, want_words);
        assert!(chunked.position() <= chunked.duration());
    }
}
