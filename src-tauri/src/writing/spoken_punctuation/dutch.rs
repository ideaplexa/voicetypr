use super::types::Placement::{AfterWord, Break, Closing, Joining, Opening, Spaced, Suffix};
use super::types::{always, comma, phrase_end, Language};

pub(super) const DUTCH: Language = Language {
    code: "nl",
    prefix: "commando",
    escape: "letterlijk",
    articles: &[
        "een", "de", "het", "dit", "deze", "mijn", "jouw", "onze", "hun", "elk", "elke",
    ],
    fixed_phrases: &[],
    commands: &[
        comma(&["komma"]),
        phrase_end(&["punt"]),
        always(&["puntkomma"], ";", AfterWord),
        always(
            &["dubbele punt", "dubbelepunt", "dubbelpunt"],
            ":",
            AfterWord,
        ),
        always(&["vraagteken"], "?", AfterWord),
        always(&["uitroepteken"], "!", AfterWord),
        always(&["nieuwe regel", "nieuwe lijn"], "\n", Break),
        always(&["nieuwe alinea", "nieuwe paragraaf"], "\n\n", Break),
        always(
            &[
                "aanhalingsteken openen",
                "aanhalingstekens openen",
                "aanhalingsteken open",
                "open aanhalingsteken",
            ],
            "“",
            Opening,
        ),
        always(
            &[
                "aanhalingsteken sluiten",
                "aanhalingstekens sluiten",
                "aanhalingsteken sluit",
                "sluit aanhalingsteken",
            ],
            "”",
            Closing,
        ),
        always(
            &["haakje openen", "haakje open", "open haakje"],
            "(",
            Opening,
        ),
        always(
            &["haakje sluiten", "haakje sluit", "sluit haakje"],
            ")",
            Closing,
        ),
        always(
            &[
                "vierkante haak openen",
                "vierkante haak open",
                "blokhaak open",
            ],
            "[",
            Opening,
        ),
        always(
            &[
                "vierkante haak sluiten",
                "vierkante haak sluit",
                "blokhaak sluit",
            ],
            "]",
            Closing,
        ),
        always(&["gedachtestreepje"], "–", Spaced),
        always(&["koppelteken"], "-", Joining),
        always(&["schuine streep"], "/", Joining),
        always(&["backslash"], "\\", Joining),
        always(&["ampersand", "en-teken"], "&", Spaced),
        always(&["procentteken"], "%", Suffix),
        always(&["plusteken"], "+", Spaced),
        always(&["minteken"], "-", Spaced),
        always(&["isgelijkteken", "gelijkteken"], "=", Spaced),
    ],
};
