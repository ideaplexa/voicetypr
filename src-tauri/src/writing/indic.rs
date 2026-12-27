//! App adapter for the core Indic output stage: supplies the user's settings
//! and protected spellings.
use super::{format::protected_terms, settings::*};
use transcript_text::scripts::IndicPolishIntent;

pub(super) use voicetypr_core::indic::own_provider;

pub(super) fn intent(
    settings: &WritingSettings,
    code: &str,
    own: bool,
) -> Option<IndicPolishIntent> {
    voicetypr_core::indic::intent(settings.indic_output, code, own, || {
        protected_terms(settings, Some(code))
    })
}

pub(super) struct Delivery<'a> {
    pub code: &'a str,
    pub settings: &'a WritingSettings,
    pub recognized: Option<&'a str>,
    pub attempted: bool,
    pub failed: bool,
}

impl Delivery<'_> {
    pub fn apply(
        self,
        text: &mut String,
        operations: &mut Vec<AppliedWritingOperation>,
        warnings: &mut Vec<WritingWarning>,
    ) {
        let (settings, code) = (self.settings, self.code);
        voicetypr_core::indic::Delivery {
            code,
            settings: settings.indic_output,
            recognized: self.recognized,
            attempted: self.attempted,
            failed: self.failed,
        }
        .apply(text, operations, warnings, || {
            protected_terms(settings, Some(code))
        });
    }
}

#[cfg(test)]
mod tests;
