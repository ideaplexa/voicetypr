//! Identity of one dictation take: the recording generation it began with.

use crate::menu::languages::LanguageResolution;
use std::sync::Mutex;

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

/// The take's result is no longer wanted, so nothing of it is delivered,
/// saved or shown. Today a newer take abandons every older one; the dictation
/// queue (MOI-1284) keeps waiting takes. Whether a take still owns the
/// microphone, the pill's live surfaces and the recording state is
/// `recording_generation_is_stale`.
pub(crate) fn abandoned(generation: u64) -> bool {
    crate::commands::audio::recording_generation_is_stale(generation)
}

/// The latest take's language resolution. Only one take transcribes at a
/// time, so the slot holds one; a stale take never reads a newer take's value.
static LANGUAGE: Mutex<Option<(TakeId, LanguageResolution)>> = Mutex::new(None);

pub(crate) fn set_language(take: TakeId, resolution: LanguageResolution) {
    if let Ok(mut slot) = LANGUAGE.lock() {
        *slot = Some((take, resolution));
    }
}

/// What the take did with the user's language. The outcome model presents a
/// resolution that is not honoured as a note on the delivered take (VOIC-26).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn language(take: TakeId) -> Option<LanguageResolution> {
    let slot = LANGUAGE.lock().ok()?;
    slot.as_ref()
        .filter(|(owner, _)| *owner == take)
        .map(|(_, resolution)| resolution.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_take_reads_only_its_own_language_resolution() {
        let older = TakeId::new(41);
        let newer = TakeId::new(42);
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
