//! Pause-aligned spans of a live recording (16 kHz mono).
//!
//! Speech is told from silence relative to the speaker's own level, so the same
//! rule works on raw device audio and on normalized audio. A pause long enough to
//! end a span reports where the span could be cut; the caller decides whether to
//! cut there ([`PauseSpans::commit`]), for example once the engine has ended a
//! sentence at that point. A span that reaches `max_span_ms` is cut at its
//! longest gap without asking.

pub(crate) const SAMPLE_RATE: usize = 16_000;
/// Shortest span every local engine decodes: Whisper's transcriber rejects audio
/// under 0.5 s and the Parakeet sidecar under 0.3 s.
pub(crate) const MIN_DECODE_SAMPLES: usize = crate::whisper::transcriber::MIN_AUDIO_SAMPLES;
const _: () = assert!(MIN_DECODE_SAMPLES >= 300 * SAMPLE_RATE / 1000);
const SILENCE_DB: f32 = -120.0;
const LEVEL_DECAY_DB_PER_FRAME: f32 = 0.05;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PauseSpanConfig {
    pub frame_ms: usize,
    pub min_pause_ms: usize,
    pub max_span_ms: usize,
    pub speech_run_ms: usize,
    pub drop_db: f32,
    pub floor_db: f32,
    pub first_speech_db: f32,
}

impl Default for PauseSpanConfig {
    fn default() -> Self {
        Self {
            frame_ms: 20,
            min_pause_ms: 400,
            max_span_ms: 28_000,
            speech_run_ms: 160,
            drop_db: 30.0,
            floor_db: -70.0,
            first_speech_db: -50.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpanEvent {
    /// Speech paused. Audio `[start, cut)` holds every word since `start`.
    /// `firm` when the span reached its maximum length and was cut already.
    Pause {
        start: usize,
        cut: usize,
        firm: bool,
    },
    /// Speech resumed after a pause that was not committed.
    Resume,
}

pub(crate) struct PauseSpans {
    cfg: PauseSpanConfig,
    frame_len: usize,
    partial: Vec<f32>,
    frames: usize,
    level_db: Option<f32>,
    loud_run: usize,
    loud_run_peak_db: f32,
    quiet_run: usize,
    span_start: usize,
    speech_end: Option<usize>,
    speech_in_span: bool,
    pending_cut: Option<usize>,
    /// Gaps between words in the open span: (length in frames, cut point).
    gaps: Vec<(usize, usize)>,
}

impl PauseSpans {
    pub(crate) fn new(cfg: PauseSpanConfig) -> Self {
        let frame_len = SAMPLE_RATE * cfg.frame_ms / 1000;
        Self {
            cfg,
            frame_len,
            partial: Vec::with_capacity(frame_len),
            frames: 0,
            level_db: None,
            loud_run: 0,
            loud_run_peak_db: SILENCE_DB,
            quiet_run: 0,
            span_start: 0,
            speech_end: None,
            speech_in_span: false,
            pending_cut: None,
            gaps: Vec::new(),
        }
    }

    /// Start of the audio not yet covered by a committed span.
    #[cfg(test)]
    pub(crate) fn span_start(&self) -> usize {
        self.span_start
    }

    /// Cut of the last pause that speech has not overturned: when the recording
    /// ends now, `[span_start, cut)` already holds every word since `span_start`.
    pub(crate) fn pending_cut(&self) -> Option<usize> {
        self.pending_cut
    }

    /// Whether any speech arrived since the last cut.
    #[cfg(test)]
    pub(crate) fn speech_in_span(&self) -> bool {
        self.speech_in_span
    }

    /// Cut at `cut`, a point an earlier [`SpanEvent::Pause`] offered. Points at or
    /// before the current start change nothing.
    pub(crate) fn commit(&mut self, cut: usize) {
        if cut <= self.span_start {
            return;
        }
        self.span_start = cut;
        self.drop_gaps_before(cut);
        self.speech_in_span = self.speech_end.is_some_and(|end| end > cut);
    }

    pub(crate) fn push(&mut self, samples: &[f32], events: &mut Vec<SpanEvent>) {
        let mut rest = samples;
        while !rest.is_empty() {
            let take = (self.frame_len - self.partial.len()).min(rest.len());
            self.partial.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if self.partial.len() == self.frame_len {
                let energy =
                    self.partial.iter().map(|s| s * s).sum::<f32>() / self.frame_len as f32;
                self.partial.clear();
                let db = 10.0 * (energy + 1e-12).log10();
                self.on_frame(db > self.threshold_db(), db, events);
            }
        }
    }

    /// Advance one frame whose speech decision was made elsewhere, for example by
    /// a voice-activity model working on frames of the same length.
    pub(crate) fn push_decided_frame(&mut self, speech: bool, events: &mut Vec<SpanEvent>) {
        self.on_frame(speech, 0.0, events);
    }

    fn ms_to_frames(&self, ms: usize) -> usize {
        (ms / self.cfg.frame_ms).max(1)
    }

    fn threshold_db(&self) -> f32 {
        match self.level_db {
            Some(level) => (level - self.cfg.drop_db).max(self.cfg.floor_db),
            None => self.cfg.first_speech_db,
        }
    }

    fn on_frame(&mut self, loud: bool, db: f32, events: &mut Vec<SpanEvent>) {
        let frame_end = (self.frames + 1) * self.frame_len;
        self.frames += 1;
        if let Some(level) = self.level_db.as_mut() {
            *level -= LEVEL_DECAY_DB_PER_FRAME;
        }

        if loud {
            self.loud_run += 1;
            self.loud_run_peak_db = self.loud_run_peak_db.max(db);
            if self.loud_run >= self.ms_to_frames(self.cfg.speech_run_ms) {
                self.on_speech(frame_end, events);
            }
            return;
        }

        if self.loud_run > 0 && self.loud_run < self.ms_to_frames(self.cfg.speech_run_ms) {
            self.quiet_run += self.loud_run;
        }
        self.loud_run = 0;
        self.loud_run_peak_db = SILENCE_DB;
        self.quiet_run += 1;

        let Some(speech_end) = self.speech_end else {
            return;
        };
        if !self.speech_in_span {
            return;
        }
        if frame_end - self.span_start >= self.max_span_len() {
            let gap_cut = speech_end + self.quiet_run * self.frame_len / 2;
            let cut = match self.longest_gap() {
                Some((frames, cut)) if frames > self.quiet_run => cut,
                _ => gap_cut,
            };
            self.force_cut(cut, events);
            return;
        }
        let pause_frames = self.ms_to_frames(self.cfg.min_pause_ms);
        if self.quiet_run == pause_frames && self.pending_cut.is_none() {
            let cut = (speech_end + pause_frames * self.frame_len / 2).min(frame_end);
            events.push(SpanEvent::Pause {
                start: self.span_start,
                cut,
                firm: false,
            });
            self.pending_cut = Some(cut);
        }
    }

    fn on_speech(&mut self, frame_end: usize, events: &mut Vec<SpanEvent>) {
        let gap_frames = self.quiet_run;
        if let Some(previous_end) = self.speech_end {
            if gap_frames > 0 && self.speech_in_span {
                self.gaps
                    .push((gap_frames, previous_end + gap_frames * self.frame_len / 2));
            }
        }
        self.quiet_run = 0;
        if !self.speech_in_span && frame_end - self.span_start >= self.max_span_len() {
            // Speech resumes after a silence that alone outlasts the span limit:
            // close the silent span just before the new word, keeping the lead a
            // pause cut leaves, so the new span does not open with that silence.
            let speech_start = frame_end - self.loud_run * self.frame_len;
            let lead_frames = gap_frames.min(self.ms_to_frames(self.cfg.min_pause_ms));
            let cut = speech_start - (lead_frames * self.frame_len / 2).min(speech_start);
            if cut > self.span_start {
                self.force_cut(cut, events);
            }
        }
        let peak = self.loud_run_peak_db;
        self.level_db = Some(self.level_db.map_or(peak, |level| level.max(peak)));

        if self.pending_cut.take().is_some() && self.speech_in_span {
            events.push(SpanEvent::Resume);
        }
        self.speech_in_span = true;
        self.speech_end = Some(frame_end);

        if frame_end - self.span_start >= self.max_span_len() {
            let cut = self.longest_gap().map_or(frame_end, |(_, cut)| cut);
            self.force_cut(cut, events);
        }
    }

    /// Forget gaps that start before `cut`: a cut inside a gap used it up.
    fn drop_gaps_before(&mut self, cut: usize) {
        let half = self.frame_len / 2;
        self.gaps
            .retain(|&(frames, gap_cut)| gap_cut - frames * half >= cut);
    }

    /// Longest gap in the open span; the later one wins a tie.
    fn longest_gap(&self) -> Option<(usize, usize)> {
        self.gaps
            .iter()
            .filter(|(_, cut)| *cut > self.span_start)
            .copied()
            .max_by_key(|(frames, _)| *frames)
    }

    fn max_span_len(&self) -> usize {
        self.cfg.max_span_ms * SAMPLE_RATE / 1000
    }

    fn force_cut(&mut self, cut: usize, events: &mut Vec<SpanEvent>) {
        events.push(SpanEvent::Pause {
            start: self.span_start,
            cut,
            firm: true,
        });
        self.span_start = cut;
        self.drop_gaps_before(cut);
        self.pending_cut = None;
        self.speech_in_span = self.speech_end.is_some_and(|end| end > cut);
    }
}

/// A span as engine input, padded with trailing silence to [`MIN_DECODE_SAMPLES`]
/// so a short span (such as the tail after the last cut) never fails the take.
pub(crate) fn decode_input(span: &[f32]) -> impl Iterator<Item = f32> + '_ {
    let padding = MIN_DECODE_SAMPLES.saturating_sub(span.len());
    span.iter()
        .copied()
        .chain(std::iter::repeat_n(0.0, padding))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: usize = SAMPLE_RATE / 1000;

    fn tone(ms: usize, amplitude: f32) -> Vec<f32> {
        (0..ms * MS)
            .map(|i| amplitude * (i as f32 * 0.07).sin())
            .collect()
    }

    fn quiet(ms: usize) -> Vec<f32> {
        vec![0.0002; ms * MS]
    }

    #[test]
    fn a_span_shorter_than_any_engine_minimum_is_padded_to_it() {
        let short = tone(100, 0.3);
        let input: Vec<f32> = decode_input(&short).collect();
        assert_eq!(input.len(), MIN_DECODE_SAMPLES);
        assert_eq!(input[..short.len()], short[..]);
        assert!(input[short.len()..].iter().all(|&sample| sample == 0.0));

        let long = tone(800, 0.3);
        assert!(decode_input(&long).eq(long.iter().copied()));
    }

    fn run(parts: &[Vec<f32>], cfg: PauseSpanConfig) -> (PauseSpans, Vec<SpanEvent>) {
        let mut spans = PauseSpans::new(cfg);
        let mut events = Vec::new();
        for part in parts {
            for chunk in part.chunks(320 * 3 + 7) {
                spans.push(chunk, &mut events);
            }
        }
        (spans, events)
    }

    fn cfg() -> PauseSpanConfig {
        PauseSpanConfig {
            max_span_ms: 6_000,
            ..PauseSpanConfig::default()
        }
    }

    #[test]
    fn a_pause_after_speech_offers_the_words_so_far() {
        let (spans, events) = run(&[quiet(300), tone(1_000, 0.3), quiet(600)], cfg());
        assert_eq!(events.len(), 1);
        let SpanEvent::Pause { start, cut, firm } = events[0] else {
            panic!("expected a pause");
        };
        assert_eq!(start, 0);
        assert!(!firm);
        assert!((1_300 * MS..=1_520 * MS).contains(&cut), "cut {cut}");
        assert_eq!(spans.pending_cut(), Some(cut));
    }

    #[test]
    fn speech_after_an_uncommitted_pause_resumes_the_same_span() {
        let (spans, events) = run(&[tone(1_000, 0.3), quiet(600), tone(1_000, 0.3)], cfg());
        assert!(matches!(events[0], SpanEvent::Pause { firm: false, .. }));
        assert_eq!(events[1], SpanEvent::Resume);
        assert_eq!(spans.pending_cut(), None);
        assert_eq!(spans.span_start(), 0);
        assert!(spans.speech_in_span());
    }

    #[test]
    fn a_committed_pause_starts_the_next_span_there() {
        let mut spans = PauseSpans::new(cfg());
        let mut events = Vec::new();
        for part in [tone(2_500, 0.3), quiet(600)] {
            spans.push(&part, &mut events);
        }
        let SpanEvent::Pause { cut, .. } = events[0] else {
            panic!("expected a pause");
        };
        spans.commit(cut);
        assert_eq!(spans.span_start(), cut);
        assert!(!spans.speech_in_span());
        events.clear();
        spans.push(&tone(1_000, 0.3), &mut events);
        assert!(
            events.is_empty(),
            "speech after a committed cut voids nothing"
        );
        assert!(spans.speech_in_span());
        spans.commit(cut / 2);
        assert_eq!(
            spans.span_start(),
            cut,
            "an older cut never moves the start back"
        );
    }

    #[test]
    fn a_commit_after_speech_resumed_keeps_the_new_words_in_the_span() {
        let (mut spans, events) = run(&[tone(1_000, 0.3), quiet(600), tone(1_000, 0.3)], cfg());
        let SpanEvent::Pause { cut, .. } = events[0] else {
            panic!("expected a pause");
        };
        spans.commit(cut);
        assert_eq!(spans.span_start(), cut);
        assert!(spans.speech_in_span());
    }

    #[test]
    fn clicks_are_not_speech() {
        let (spans, events) = run(&[quiet(500), tone(60, 0.5), quiet(800)], cfg());
        assert!(events.is_empty());
        assert!(!spans.speech_in_span());
    }

    #[test]
    fn a_click_after_speech_does_not_void_the_pause() {
        let (spans, events) = run(
            &[tone(1_000, 0.3), quiet(500), tone(60, 0.5), quiet(300)],
            cfg(),
        );
        assert_eq!(events.len(), 1);
        assert!(spans.pending_cut().is_some());
    }

    #[test]
    fn quieter_breath_below_the_speakers_level_counts_as_pause() {
        let (_, events) = run(&[tone(1_000, 0.5), tone(800, 0.005), quiet(100)], cfg());
        assert!(matches!(events.first(), Some(SpanEvent::Pause { .. })));
    }

    #[test]
    fn a_span_without_pauses_is_cut_at_its_longest_gap_when_too_long() {
        let parts = [
            tone(2_000, 0.3),
            quiet(200),
            tone(1_500, 0.3),
            quiet(300),
            tone(3_000, 0.3),
        ];
        let (spans, events) = run(&parts, cfg());
        let SpanEvent::Pause { start, cut, firm } = events[0] else {
            panic!("expected a forced cut");
        };
        assert!(firm);
        assert_eq!(start, 0);
        assert!(cut > 3_700 * MS && cut < 4_000 * MS, "cut {cut}");
        assert_eq!(spans.span_start(), cut);
    }

    #[test]
    fn decided_frames_cut_like_measured_ones() {
        let mut spans = PauseSpans::new(PauseSpanConfig {
            frame_ms: 32,
            ..cfg()
        });
        let mut events = Vec::new();
        for speech in [vec![true; 40], vec![false; 14]].concat() {
            spans.push_decided_frame(speech, &mut events);
        }
        let SpanEvent::Pause { cut, .. } = events[0] else {
            panic!("expected a pause");
        };
        assert_eq!(cut, 40 * 512 + 12 * 512 / 2);
    }

    fn decided(frames: &[(bool, usize)]) -> (PauseSpans, Vec<SpanEvent>) {
        let mut spans = PauseSpans::new(PauseSpanConfig {
            frame_ms: 32,
            ..cfg()
        });
        let mut events = Vec::new();
        for &(speech, count) in frames {
            for _ in 0..count {
                spans.push_decided_frame(speech, &mut events);
            }
        }
        (spans, events)
    }

    #[test]
    fn a_span_that_falls_silent_is_closed_at_its_maximum() {
        let (spans, events) = decided(&[(true, 30), (false, 300)]);
        let forced: Vec<_> = events
            .iter()
            .filter(|event| matches!(event, SpanEvent::Pause { firm: true, .. }))
            .collect();
        assert_eq!(forced.len(), 1, "{events:?}");
        let SpanEvent::Pause { start, cut, .. } = *forced[0] else {
            unreachable!()
        };
        assert_eq!(start, 0);
        assert!(cut > 30 * 512 && cut <= 188 * 512, "cut {cut}");
        assert!(!spans.speech_in_span());
        assert_eq!(spans.span_start(), cut);
    }

    #[test]
    fn a_late_commit_keeps_a_longer_gap_found_after_it() {
        let (mut spans, events) =
            decided(&[(true, 40), (false, 14), (true, 40), (false, 30), (true, 10)]);
        let SpanEvent::Pause { cut: first_cut, .. } = events[0] else {
            panic!("expected a pause");
        };
        spans.commit(first_cut);
        let mut events = Vec::new();
        for _ in 0..120 {
            spans.push_decided_frame(true, &mut events);
        }
        let SpanEvent::Pause { cut, firm, .. } = events[0] else {
            panic!("expected a forced cut, got {events:?}");
        };
        assert!(firm);
        assert_eq!(cut, 94 * 512 + 30 * 512 / 2, "cut at the longer, later gap");
    }

    #[test]
    fn speech_after_a_silence_longer_than_the_maximum_starts_in_that_silence() {
        let (spans, events) = decided(&[(true, 30), (false, 400), (true, 10)]);
        let forced: Vec<usize> = events
            .iter()
            .filter_map(|event| match *event {
                SpanEvent::Pause {
                    cut, firm: true, ..
                } => Some(cut),
                _ => None,
            })
            .collect();
        assert_eq!(forced.len(), 2, "no cut inside the new word: {events:?}");
        assert_eq!(forced[1], 430 * 512 - 12 * 512 / 2);
        assert!(spans.speech_in_span());
    }

    #[test]
    fn a_longer_gap_before_the_commit_does_not_hide_one_after_it() {
        let (mut spans, events) = decided(&[
            (true, 20),
            (false, 30),
            (true, 20),
            (false, 14),
            (true, 20),
            (false, 20),
            (true, 10),
        ]);
        let pauses: Vec<usize> = events
            .iter()
            .filter_map(|event| match *event {
                SpanEvent::Pause { cut, .. } => Some(cut),
                _ => None,
            })
            .collect();
        spans.commit(pauses[1]);
        let mut events = Vec::new();
        for _ in 0..160 {
            spans.push_decided_frame(true, &mut events);
        }
        let SpanEvent::Pause { cut, firm, .. } = events[0] else {
            panic!("expected a forced cut, got {events:?}");
        };
        assert!(firm);
        assert_eq!(cut, 104 * 512 + 20 * 512 / 2);
    }

    #[test]
    fn silence_only_never_cuts() {
        let (spans, events) = run(&[quiet(5_000)], cfg());
        assert!(events.is_empty());
        assert!(!spans.speech_in_span());
        assert_eq!(spans.pending_cut(), None);
    }
}
