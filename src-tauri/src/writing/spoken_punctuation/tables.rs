use super::dutch::DUTCH;
use super::english::ENGLISH;
use super::french::FRENCH;
use super::german::GERMAN;
use super::italian::ITALIAN;
use super::polish::POLISH;
use super::portuguese::PORTUGUESE;
use super::spanish::SPANISH;
use super::types::Language;

pub(super) const LANGUAGES: &[Language] = &[
    ENGLISH, GERMAN, FRENCH, SPANISH, ITALIAN, PORTUGUESE, DUTCH, POLISH,
];
