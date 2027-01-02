//! Identity of one dictation take: the recording generation it began with.

use crate::menu::languages::LanguageResolution;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TakeId(u64);

impl TakeId {
    pub(crate) const fn new(generation: u64) -> Self {
        Self(generation)
    }

    pub(crate) const fn generation(self) -> u64 {
        self.0
    }
}

/// True once nothing more of this take's result should be delivered, saved
/// or shown: the take is not in the dictation queue (cancelled, settled or
/// never stopped) and is not the take on the mic. Sites asking whether the take
/// is still the newest one, which the microphone, the live pill and the
/// recording state follow, call `recording_generation_is_stale`.
pub(crate) fn abandoned(generation: u64) -> bool {
    !super::queue::is_alive(generation)
        && crate::commands::audio::recording_generation_is_stale(generation)
}

/// The take's language resolution, kept on its own record in the queue.
pub(crate) fn set_language(take: TakeId, resolution: LanguageResolution) {
    super::queue::set_language(take, resolution);
}

/// The front-door audio routing plan fixed at key-down for this take.
pub(crate) fn set_audio_plan(
    take: TakeId,
    plan: crate::recognition::audio_routing::AudioRoutingPlan,
) {
    super::queue::set_audio_plan(take.generation(), plan);
}

pub(crate) fn audio_plan(
    take: TakeId,
) -> Option<crate::recognition::audio_routing::AudioRoutingPlan> {
    super::queue::audio_plan(take.generation())
}

/// What the take did with the user's language. The outcome model presents a
/// resolution that is not honoured as a note on the delivered take (VOIC-26).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn language(take: TakeId) -> Option<LanguageResolution> {
    super::queue::language(take)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_take_reads_only_its_own_language_resolution() {
        // Each take's resolution lives on its own record in the queue.
        let older = super::super::queue::detached_test_take();
        let newer = super::super::queue::detached_test_take();
        set_language(
            newer,
            LanguageResolution::Unsupported {
                requested: "de".into(),
                used: "en".into(),
            },
        );
        assert_eq!(language(older), None);
        assert_eq!(
            language(newer).and_then(|r| r.used().map(str::to_string)),
            Some("en".into())
        );
    }
}
