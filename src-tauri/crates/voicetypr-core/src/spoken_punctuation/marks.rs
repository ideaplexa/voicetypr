/// One spoken word a recognizer wrote as two ("Strichpunkt"). A comma between
/// the halves is a real pause, and an article before them belongs to the first
/// word alone ("einen Strich Punkt").
pub(super) const SPLIT_WORDS: &[&str] = &["Strich Punkt"];

/// Marks a recognizer adds on its own around a spoken command word.
pub(super) const ENGINE_MARKS: &[char] = &[',', '.', ';', ':', '!', '?'];
/// Marks that cannot sensibly precede a mark or break the user dictated.
pub(super) const CLAUSE_MARKS: &[char] = &[',', ';', ':'];
pub(super) const CLAUSE_AND_PERIOD_MARKS: &[char] = &[',', ';', ':', '.'];
/// Characters that attach to the preceding word, so no space goes before them.
pub(super) const ATTACHES_LEFT: &[char] = &[
    ',', '.', ';', ':', '!', '?', ')', ']', '}', '“', '”', '"', '\'', '’', '…', '»', '\u{A0}',
    '\u{202F}',
];
/// After these, a following symbol needs no space of its own.
pub(super) const OPENING_SYMBOLS: &[char] = &[
    '(', '[', '{', '„', '«', '‘', '¿', '¡', '#', '\u{A0}', '\u{202F}',
];
pub(super) const SPACES: [char; 2] = [' ', '\t'];
