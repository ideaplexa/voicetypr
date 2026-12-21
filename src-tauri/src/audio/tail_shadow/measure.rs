use super::{
    Facts, Record, Route, Step2Cell, Take, DIGITAL_SILENCE_RMS, FLOORS_MS, GAPS_MS, LEVEL_WINDOW,
    RATE, SILERO_QUIET, SILERO_SPEECH, SILERO_WINDOW, SPEECH_BELOW_PEAK, STEP3_PAUSE_MS,
};

impl Record {
    pub(super) fn skipped(status: &'static str) -> Self {
        Self {
            status,
            engine: "none",
            route_class: Route::Unknown.as_str(),
            take_ms: None,
            post_roll_ms: None,
            post_roll_audio_ms: None,
            post_roll_interrupted: None,
            last_speech_to_release_ms: None,
            last_speech_to_release_level_ms: None,
            last_speech_to_release_silero_ms: None,
            post_roll_speech: None,
            post_roll_speech_level: None,
            post_roll_speech_silero: None,
            post_roll_speech_recorder: None,
            silero_context_ms: None,
            prep_ms: None,
            release_to_decode_ms: None,
            decode_ms: None,
            step1_accept: None,
            step1_saved_ms: None,
            step1_discard_delay_ms: None,
            step2: Vec::new(),
            step3_trigger_ms_before_release: None,
            step3_saved_ms: None,
            step3_false_triggers: None,
            runtime_ms: 0,
        }
    }
}

pub(super) fn samples_ms(samples: usize) -> u64 {
    (samples as u64 * 1000) / RATE as u64
}

pub(super) fn ms_samples(ms: u64) -> usize {
    (ms as usize).saturating_mul(RATE) / 1000
}

struct Windows {
    /// (start, end, speech-like) per 20 ms level window.
    level: Vec<(usize, usize, bool)>,
    /// (start, end, probability) per Silero window.
    silero: Option<Vec<(usize, usize, f32)>>,
}

impl Windows {
    fn new(take: &Take<'_>) -> Self {
        let rms: Vec<(usize, usize, f32)> = take
            .samples
            .chunks(LEVEL_WINDOW)
            .enumerate()
            .map(|(i, chunk)| {
                let energy = chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len() as f32;
                let start = i * LEVEL_WINDOW;
                (start, start + chunk.len(), energy.sqrt())
            })
            .collect();
        let peak = rms.iter().map(|w| w.2).fold(0.0_f32, f32::max);
        let threshold = (peak * SPEECH_BELOW_PEAK).clamp(
            DIGITAL_SILENCE_RMS,
            super::speech_evidence::NO_SPEECH_WINDOW_RMS_FLOOR,
        );
        let level = rms
            .into_iter()
            .map(|(start, end, rms)| (start, end, rms >= threshold))
            .collect();
        let silero = take.silero.map(|(offset, probabilities)| {
            probabilities
                .iter()
                .enumerate()
                .map(|(i, &p)| {
                    let start = offset + i * SILERO_WINDOW;
                    (start, (start + SILERO_WINDOW).min(take.samples.len()), p)
                })
                .filter(|w| w.0 < w.1)
                .collect()
        });
        Self { level, silero }
    }

    fn level_speech_in(&self, from: usize, to: usize) -> bool {
        self.level
            .iter()
            .any(|&(s, e, speech)| speech && s < to && e > from)
    }

    fn silero_speech_in(&self, from: usize, to: usize) -> Option<bool> {
        self.silero.as_ref().map(|w| {
            w.iter()
                .any(|&(s, e, p)| p >= SILERO_SPEECH && s < to && e > from)
        })
    }

    /// Positive quiet evidence: no speech-like level window, and Silero covers the
    /// span with every window below the quiet threshold.
    fn quiet(&self, from: usize, to: usize) -> bool {
        let Some(silero) = &self.silero else {
            return false;
        };
        let covered = silero.first().is_some_and(|w| w.0 <= from);
        covered
            && !self.level_speech_in(from, to)
            && silero
                .iter()
                .all(|&(s, e, p)| p < SILERO_QUIET || s >= to || e <= from)
    }

    fn last_level_speech_before(&self, cut: usize) -> Option<usize> {
        self.level
            .iter()
            .filter(|&&(s, _, speech)| speech && s < cut)
            .map(|&(_, e, _)| e.min(cut))
            .max()
    }

    fn last_silero_speech_before(&self, cut: usize) -> Option<usize> {
        self.silero
            .as_ref()?
            .iter()
            .filter(|&&(s, _, p)| p >= SILERO_SPEECH && s < cut)
            .map(|&(_, e, _)| e.min(cut))
            .max()
    }

    /// Pauses of at least step 3's length between speech-like level windows before
    /// the last speech: each would have started a speculation that later speech
    /// invalidated.
    fn internal_pauses(&self, cut: usize) -> u64 {
        let pause = ms_samples(STEP3_PAUSE_MS);
        let mut previous_end: Option<usize> = None;
        let mut pauses = 0;
        for &(start, end, _) in self.level.iter().filter(|w| w.2 && w.0 < cut) {
            if previous_end.is_some_and(|previous| start >= previous + pause) {
                pauses += 1;
            }
            previous_end = Some(end);
        }
        pauses
    }
}

pub(in crate::audio) fn measure(take: &Take<'_>, facts: &Facts) -> Record {
    let windows = Windows::new(take);
    let end = take.samples.len();
    let cut = take.cut.min(end);
    let level_last = windows.last_level_speech_before(cut);
    let silero_last = windows.last_silero_speech_before(cut);
    let last = level_last.max(silero_last);
    let gap_ms = last.map(|l| samples_ms(cut - l));

    let level_tail = windows.level_speech_in(cut, end);
    let silero_tail = windows.silero_speech_in(cut, end);
    // Without Silero the tail cannot be proven quiet: count it as speech.
    let tail_speech = level_tail || silero_tail.unwrap_or(true) || facts.recorder_post_roll_speech;

    // An interrupted post-roll recorded less than the configured wait; the overlap
    // is the audio actually recorded after the release.
    let post_roll = facts.post_roll_ms.min(samples_ms(end - cut));
    let work = facts
        .decode_ms
        .map(|decode| decode + facts.prep_ms.unwrap_or(0));
    let step1_accept = !tail_speech;
    let step1_saved = work.map(|work| if step1_accept { work.min(post_roll) } else { 0 });
    let step1_discard_delay = work.map(|work| {
        if step1_accept {
            0
        } else {
            work.saturating_sub(post_roll)
        }
    });

    let mut step2 = Vec::with_capacity(GAPS_MS.len() * FLOORS_MS.len());
    for gap in GAPS_MS {
        for floor in FLOORS_MS {
            let evidence_from = cut.saturating_sub(ms_samples(gap));
            let evidence_to = (cut + ms_samples(floor)).min(end);
            // Rule (c), the recorder's 0.005 RMS veto, is applied causally: a level-quiet
            // span holds no window above 0.003 RMS, so the recorder cannot have fired
            // inside it. A flag set at the end of the post-roll therefore marks speech
            // after the floor, which ending early would have lost.
            let end_early = facts.route.short_latency()
                && floor < post_roll
                && cut >= ms_samples(gap)
                && cut + ms_samples(floor) <= end
                && windows.quiet(evidence_from, evidence_to);
            let rest_speech = windows.level_speech_in(evidence_to, end)
                || windows.silero_speech_in(evidence_to, end).unwrap_or(true)
                || facts.recorder_post_roll_speech;
            step2.push(Step2Cell {
                gap_ms: gap,
                floor_ms: floor,
                end_early,
                lost_speech: end_early && rest_speech,
                saved_ms: if end_early { post_roll - floor } else { 0 },
            });
        }
    }

    let step3_gap = gap_ms.filter(|&gap| step1_accept && gap >= STEP3_PAUSE_MS);
    let step3_saved = work.map(|work| match step3_gap {
        Some(gap) => work.min(post_roll + gap - STEP3_PAUSE_MS),
        None => step1_saved.unwrap_or(0),
    });

    Record {
        status: if take.silero.is_some() {
            "complete"
        } else {
            "complete_no_silero"
        },
        engine: "none",
        route_class: facts.route.as_str(),
        take_ms: Some(samples_ms(end)),
        post_roll_ms: Some(facts.post_roll_ms),
        post_roll_audio_ms: Some(samples_ms(end - cut)),
        post_roll_interrupted: Some(facts.post_roll_interrupted),
        last_speech_to_release_ms: gap_ms,
        last_speech_to_release_level_ms: level_last.map(|l| samples_ms(cut - l)),
        last_speech_to_release_silero_ms: silero_last.map(|l| samples_ms(cut - l)),
        post_roll_speech: Some(tail_speech),
        post_roll_speech_level: Some(level_tail),
        post_roll_speech_silero: silero_tail,
        post_roll_speech_recorder: Some(facts.recorder_post_roll_speech),
        silero_context_ms: take
            .silero
            .map(|(start, _)| samples_ms(cut.saturating_sub(start))),
        prep_ms: facts.prep_ms,
        release_to_decode_ms: facts.release_to_decode_ms,
        decode_ms: facts.decode_ms,
        step1_accept: Some(step1_accept),
        step1_saved_ms: step1_saved,
        step1_discard_delay_ms: step1_discard_delay,
        step2,
        step3_trigger_ms_before_release: step3_gap.map(|gap| gap - STEP3_PAUSE_MS),
        step3_saved_ms: step3_saved,
        step3_false_triggers: Some(windows.internal_pauses(last.unwrap_or(0))),
        runtime_ms: 0,
    }
}
