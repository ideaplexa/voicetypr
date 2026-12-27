use super::types::Placement::{AfterWord, Break, Closing, Joining, Opening, Spaced, Suffix};
use super::types::{always, comma, phrase_end, prefixed, Language};

pub(super) const ITALIAN: Language = Language {
    code: "it",
    prefix: "comando",
    escape: "letterale",
    articles: &[
        "un", "uno", "una", "il", "lo", "la", "i", "gli", "le", "questo", "questa", "questi",
        "queste", "quel", "quello", "quella", "mio", "mia", "tuo", "tua", "suo", "sua", "nostro",
        "nostra", "ogni",
    ],
    fixed_phrases: &["in punto"],
    commands: &[
        comma(&["virgola"]),
        phrase_end(&["punto"]),
        always(&["punto e a capo"], ".\n", Break),
        always(&["punto e virgola"], ";", AfterWord),
        prefixed(&["due punti"], ":", AfterWord),
        always(&["punto interrogativo", "punto di domanda"], "?", AfterWord),
        always(&["punto esclamativo"], "!", AfterWord),
        always(&["puntini di sospensione"], "…", AfterWord),
        always(&["nuova riga"], "\n", Break),
        prefixed(&["a capo"], "\n", Break),
        always(&["nuovo paragrafo"], "\n\n", Break),
        always(
            &["apri virgolette", "aperte virgolette", "virgolette aperte"],
            "“",
            Opening,
        ),
        always(
            &[
                "chiudi virgolette",
                "chiuse virgolette",
                "virgolette chiuse",
            ],
            "”",
            Closing,
        ),
        always(&["apri virgolette angolari"], "«", Opening),
        always(&["chiudi virgolette angolari"], "»", Closing),
        always(
            &[
                "apri parentesi",
                "aperta parentesi",
                "parentesi aperta",
                "parentesi tonda aperta",
            ],
            "(",
            Opening,
        ),
        always(
            &[
                "chiudi parentesi",
                "chiusa parentesi",
                "parentesi chiusa",
                "parentesi tonda chiusa",
            ],
            ")",
            Closing,
        ),
        always(
            &["apri parentesi quadra", "parentesi quadra aperta"],
            "[",
            Opening,
        ),
        always(
            &["chiudi parentesi quadra", "parentesi quadra chiusa"],
            "]",
            Closing,
        ),
        prefixed(&["trattino"], "-", Joining),
        always(
            &["barra rovesciata", "barra retroversa", "sbarretta inversa"],
            "\\",
            Joining,
        ),
        always(&["barra obliqua"], "/", Joining),
        prefixed(&["barra", "sbarretta"], "/", Joining),
        prefixed(&["asterisco"], "*", Suffix),
        always(&["e commerciale"], "&", Spaced),
        always(
            &["simbolo di percentuale", "segno di percentuale"],
            "%",
            Suffix,
        ),
        prefixed(&["cancelletto"], "#", Opening),
        always(&["segno più"], "+", Spaced),
        always(&["segno meno"], "-", Spaced),
        always(&["segno uguale"], "=", Spaced),
    ],
};
