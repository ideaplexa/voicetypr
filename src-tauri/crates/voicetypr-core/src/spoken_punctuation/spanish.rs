use super::types::Placement::{AfterWord, Break, Closing, Joining, Opening, Spaced, Suffix};
use super::types::{always, comma, phrase_end, prefixed, Language};

pub(super) const SPANISH: Language = Language {
    code: "es",
    prefix: "comando",
    escape: "literal",
    articles: &[
        "un", "una", "unos", "unas", "el", "la", "los", "las", "este", "esta", "estos", "estas",
        "ese", "esa", "esos", "esas", "aquel", "aquella", "mi", "mis", "tu", "tus", "su", "sus",
        "nuestro", "nuestra", "cada", "cierto", "cierta",
    ],
    fixed_phrases: &["en punto"],
    commands: &[
        comma(&["coma"]),
        phrase_end(&["punto", "punto final"]),
        always(&["punto y seguido"], ".", AfterWord),
        always(&["punto y aparte"], ".\n\n", Break),
        always(&["punto y coma"], ";", AfterWord),
        prefixed(&["dos puntos"], ":", AfterWord),
        always(
            &[
                "signo de interrogación",
                "cerrar interrogación",
                "cierra interrogación",
            ],
            "?",
            AfterWord,
        ),
        always(
            &[
                "abrir interrogación",
                "abre interrogación",
                "signo de apertura de interrogación",
            ],
            "¿",
            Opening,
        ),
        always(
            &[
                "signo de exclamación",
                "cerrar exclamación",
                "cierra exclamación",
            ],
            "!",
            AfterWord,
        ),
        always(
            &[
                "abrir exclamación",
                "abre exclamación",
                "signo de apertura de exclamación",
            ],
            "¡",
            Opening,
        ),
        always(&["puntos suspensivos"], "…", AfterWord),
        always(
            &["nueva línea", "nueva linea", "salto de línea"],
            "\n",
            Break,
        ),
        always(&["nuevo párrafo", "nuevo parrafo"], "\n\n", Break),
        always(
            &["abrir comillas", "abre comillas", "comillas izquierdas"],
            "«",
            Opening,
        ),
        always(
            &["cerrar comillas", "cierra comillas", "comillas derechas"],
            "»",
            Closing,
        ),
        always(
            &[
                "abrir paréntesis",
                "abre paréntesis",
                "abrir parentesis",
                "paréntesis de apertura",
            ],
            "(",
            Opening,
        ),
        always(
            &[
                "cerrar paréntesis",
                "cierra paréntesis",
                "cerrar parentesis",
                "paréntesis de cierre",
            ],
            ")",
            Closing,
        ),
        always(
            &["abrir corchete", "abre corchete", "corchete de apertura"],
            "[",
            Opening,
        ),
        always(
            &["cerrar corchete", "cierra corchete", "corchete de cierre"],
            "]",
            Closing,
        ),
        always(&["guion corto", "guión corto"], "-", Joining),
        prefixed(&["guion", "guión"], "-", Joining),
        always(&["barra invertida", "barra inversa"], "\\", Joining),
        always(&["barra inclinada", "barra diagonal"], "/", Joining),
        prefixed(&["barra"], "/", Joining),
        prefixed(&["asterisco"], "*", Suffix),
        always(&["y comercial"], "&", Spaced),
        prefixed(&["ampersand"], "&", Spaced),
        always(
            &["signo de porcentaje", "signo de por ciento"],
            "\u{A0}%",
            Suffix,
        ),
        always(&["signo más"], "+", Spaced),
        always(&["signo menos"], "-", Spaced),
        always(&["signo igual"], "=", Spaced),
    ],
};
