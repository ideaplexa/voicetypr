use super::tables::LANGUAGES;
use super::{SpokenPunctuationCommand, SpokenPunctuationLanguage};

/// The command tables, for the Settings reference.
pub fn spoken_punctuation_reference() -> Vec<SpokenPunctuationLanguage> {
    LANGUAGES
        .iter()
        .map(|language| SpokenPunctuationLanguage {
            code: language.code,
            prefix: language.prefix,
            escape: language.escape,
            commands: language
                .commands
                .iter()
                .map(|command| SpokenPunctuationCommand {
                    phrases: command.phrases.to_vec(),
                    symbol: command.symbol.trim_matches(['\u{A0}', '\u{202F}']),
                    trigger: command.trigger,
                })
                .collect(),
        })
        .collect()
}
