use super::*;

pub(crate) fn retains_capture(generation: u64) -> bool {
    with_record(generation, |r| {
        r.eager_final.as_ref().is_some_and(|t| t.pending.is_some())
    })
    .unwrap_or(false)
}

/// The release mark: the user let go and the stop is about to be called. Read-only
/// on the recorder side; it records how many frames the tap had delivered.
pub(crate) fn release_mark(generation: u64) {
    with_record(generation, |r| {
        if let Some(p) = r.eager_final.as_ref().and_then(|t| t.pending.as_ref()) {
            let _ = p.stop.release.set(p.stop.delivered.load(Ordering::Acquire));
        }
    });
}

/// The recorder's own post-roll speech verdict, after its stop returned.
pub(crate) fn post_roll(generation: u64, speech: Option<bool>) {
    with_record(generation, |r| {
        if let Some(t) = &mut r.eager_final {
            t.post_roll_speech = speech;
        }
    });
}

pub(crate) fn released(generation: u64, requested: Instant) {
    with_record(generation, |r| {
        if let Some(t) = &mut r.eager_final {
            t.released = Some(requested);
            if let Some(p) = &t.pending {
                p.stop.wav_ready.store(true, Ordering::Release);
            }
        }
    });
}

pub(crate) fn pasted(generation: u64) {
    let metrics = with_record(generation, |r| {
        let t = r.eager_final.as_ref()?;
        let released = t.released?;
        let route = match (t.reason, t.mode) {
            (Reason::None, Mode::Eager) => "eager",
            (Reason::None, Mode::Overlap) => "overlap",
            _ => "stock",
        };
        Some((
            route,
            t.windows,
            t.tail.as_millis(),
            released.elapsed().as_millis(),
            t.reason as u8,
            t.stages,
        ))
    })
    .flatten();
    if let Some((route, windows, tail, paste, reason, stages)) = metrics {
        let stages = stage_fields(stages);
        log::info!("eager_final route={route} windows_committed={windows} tail_ms={tail} release_to_paste_ms={paste} fallback_reason={reason} {stages}");
    }
}

fn stage_fields(stages: [u32; STAGES.len()]) -> String {
    STAGES
        .iter()
        .zip(stages)
        .map(|(name, ms)| match ms {
            NOT_REACHED => format!("{name}_ms=na"),
            ms => format!("{name}_ms={ms}"),
        })
        .collect::<Vec<_>>()
        .join(" ")
}
