//! The Polish style a take asks for.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub enum EnhancementPreset {
    PersonalDictation,
    CleanDictation,
    Writing,
    Notes,
    Message,
    Code,
}

impl EnhancementPreset {
    pub fn requires_ai_formatting(self) -> bool {
        !matches!(self, Self::PersonalDictation)
    }
}

pub fn migrate_preset_str(raw: &str, ai_enabled: bool) -> EnhancementPreset {
    match raw {
        "PersonalDictation" => EnhancementPreset::PersonalDictation,
        "CleanDictation" => EnhancementPreset::CleanDictation,
        "Writing" => EnhancementPreset::Writing,
        "Notes" => EnhancementPreset::Notes,
        "Message" => EnhancementPreset::Message,
        "Code" => EnhancementPreset::Code,
        "Coding" | "Prompts" | "Commit" => EnhancementPreset::Code,
        "Email" => EnhancementPreset::Writing,
        "Default" => {
            if ai_enabled {
                EnhancementPreset::CleanDictation
            } else {
                EnhancementPreset::PersonalDictation
            }
        }
        _ => EnhancementPreset::PersonalDictation,
    }
}

impl<'de> Deserialize<'de> for EnhancementPreset {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Ok(migrate_preset_str(&s, false))
    }
}
