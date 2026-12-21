use super::types::Placement::{AfterWord, Break, Closing, Joining, Opening, Spaced, Suffix};
use super::types::{always, comma, phrase_end, prefixed, Language};

pub(super) const GERMAN: Language = Language {
    code: "de",
    prefix: "Befehl",
    escape: "wörtlich",
    articles: &[
        "ein", "eine", "einen", "einem", "einer", "eines", "der", "die", "das", "dem", "den",
        "des", "dieser", "diese", "dieses", "diesem", "diesen", "mein", "meine", "meinen",
        "meinem", "meiner", "seine", "seinen", "seinem", "seiner", "ihre", "ihren", "ihrem",
        "ihrer", "unser", "unsere", "jeder", "jede", "jedes", "jedem", "jeden",
    ],
    fixed_phrases: &[],
    commands: &[
        comma(&["Komma", "Beistrich"]),
        phrase_end(&["Punkt"]),
        always(&["Satzendpunkt"], ".", AfterWord),
        // "Strich Punkt" and "Strich-Punkt" are how a customer's Whisper wrote "Strichpunkt".
        always(
            &["Strichpunkt", "Strich Punkt", "Strich-Punkt", "Semikolon"],
            ";",
            AfterWord,
        ),
        always(&["Doppelpunkt"], ":", AfterWord),
        always(&["Fragezeichen"], "?", AfterWord),
        always(
            &[
                "Ausrufezeichen",
                "Ausrufungszeichen",
                "Ausrufzeichen",
                "Rufzeichen",
            ],
            "!",
            AfterWord,
        ),
        always(&["neue Zeile"], "\n", Break),
        always(&["neuer Absatz"], "\n\n", Break),
        // "Ausführungszeichen" is how a customer's Whisper heard "Anführungszeichen".
        always(
            &[
                "Anführungszeichen auf",
                "Anführungszeichen unten",
                "Ausführungszeichen auf",
                "Ausführungszeichen unten",
                "Gänsefüßchen unten",
            ],
            "„",
            Opening,
        ),
        always(
            &[
                "Anführungszeichen zu",
                "Anführungszeichen oben",
                "Ausführungszeichen zu",
                "Ausführungszeichen oben",
                "Gänsefüßchen oben",
            ],
            "“",
            Closing,
        ),
        // "Glammer" is how a customer's Whisper heard an Austrian "Klammer".
        always(&["Klammer auf", "Glammer auf"], "(", Opening),
        always(&["Klammer zu", "Glammer zu"], ")", Closing),
        always(&["eckige Klammer auf", "eckige Glammer auf"], "[", Opening),
        always(&["eckige Klammer zu", "eckige Glammer zu"], "]", Closing),
        always(
            &["geschweifte Klammer auf", "geschweifte Glammer auf"],
            "{",
            Opening,
        ),
        always(
            &["geschweifte Klammer zu", "geschweifte Glammer zu"],
            "}",
            Closing,
        ),
        always(&["Gedankenstrich"], "–", Spaced),
        always(&["Bindestrich"], "-", Joining),
        always(
            &["Paragraphzeichen", "Paragrafzeichen", "Paragraphenzeichen"],
            "§\u{A0}",
            Opening,
        ),
        always(&["Prozentzeichen"], "\u{A0}%", Suffix),
        always(&["Und-Zeichen", "Undzeichen", "Ampersand"], "&", Spaced),
        always(&["Rautezeichen"], "#", Opening),
        prefixed(&["Raute"], "#", Opening),
        always(&["Sternchen"], "*", Suffix),
        always(&["Pluszeichen"], "+", Spaced),
        always(&["Minuszeichen"], "-", Spaced),
        always(&["Gleichheitszeichen", "Istgleichzeichen"], "=", Spaced),
        always(&["Schrägstrich"], "/", Joining),
        always(&["umgekehrter Schrägstrich", "Backslash"], "\\", Joining),
    ],
};
