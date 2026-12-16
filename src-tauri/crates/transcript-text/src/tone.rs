//! Numeric evidence about register. The input text never leaves extraction.
use serde::{Deserialize, Serialize};

pub const MIN_SAMPLES: u32 = 3;

#[derive(Debug)]
pub struct ToneObservation {
    formality: Option<f32>,
    brevity: Option<f32>,
    contractions: Option<f32>,
    period: Option<f32>,
    exclamation: Option<f32>,
    greeting_signoff: f32,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppToneProfile {
    pub sample_count: u32,
    pub formality_score: f32,
    pub brevity_score: f32,
    pub contraction_preference: f32,
    pub trailing_period_preference: f32,
    pub exclamation_preference: f32,
    pub greeting_signoff_preference: f32,
    pub updated_at_ms: u64,
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphabetic() && c != '\'' && c != '’')
        .filter(|word| !word.is_empty())
        .map(|word| word.to_lowercase().replace('’', "'"))
        .collect()
}

fn contractions(words: &[String]) -> usize {
    words
        .iter()
        .filter(|word| {
            word.as_str() == "let's"
                || ["n't", "'m", "'re", "'ve", "'ll", "'d"]
                    .iter()
                    .any(|suffix| word.ends_with(suffix))
                || matches!(
                    word.as_str(),
                    "it's" | "that's" | "what's" | "he's" | "she's"
                )
        })
        .count()
}

pub fn extract_tone_observation(delivered: &str, edited_final: Option<&str>) -> ToneObservation {
    let final_text = edited_final.unwrap_or(delivered).trim();
    let before = words(delivered);
    let after = words(final_text);
    let before_contractions = contractions(&before);
    let after_contractions = contractions(&after);
    let greeting = after.first().map(String::as_str);
    let signoff = after.last().map(String::as_str);
    let expanded = after.windows(2).any(|pair| {
        matches!(
            (pair[0].as_str(), pair[1].as_str()),
            ("i", "am" | "will" | "would" | "have" | "cannot")
                | ("you" | "we" | "they", "are" | "will" | "would" | "have")
                | (
                    "do" | "does" | "did" | "is" | "are" | "was" | "were" | "would" | "could",
                    "not"
                )
                | ("it" | "he" | "she" | "that", "is")
        )
    });
    let formality = match greeting {
        Some("dear") => Some(1.0),
        Some("hey" | "yo") => Some(-1.0),
        Some("hi" | "hello") => Some(0.35),
        _ if expanded && after_contractions == 0 => Some(0.6),
        _ if after_contractions > 0 => Some(-0.5),
        _ => None,
    };
    let brevity = if edited_final.is_some() && after.len() < before.len() {
        Some(-1.0)
    } else if edited_final.is_some() && after.len() > before.len() {
        Some(1.0)
    } else {
        None
    };
    ToneObservation {
        formality,
        brevity,
        contractions: if after_contractions > 0 {
            Some(1.0)
        } else if expanded || before_contractions > 0 {
            Some(-1.0)
        } else {
            None
        },
        period: (after.len() <= 20
            && !final_text.ends_with(['!', '?', '…'])
            && !final_text.ends_with("..."))
        .then(|| if final_text.ends_with('.') { 1.0 } else { -1.0 }),
        exclamation: if final_text.contains('!') {
            Some(1.0)
        } else if delivered.contains('!') {
            Some(-1.0)
        } else {
            None
        },
        greeting_signoff: f32::from(
            matches!(greeting, Some("dear" | "hi" | "hello" | "hey"))
                || matches!(signoff, Some("regards" | "sincerely" | "cheers")),
        ),
    }
}

impl AppToneProfile {
    pub fn record_observation(&mut self, obs: ToneObservation, now_ms: u64) {
        const WEIGHT: f32 = 0.3;
        let update = |score: &mut f32, observed: Option<f32>| {
            let evidence = observed.unwrap_or_default();
            *score = (*score + WEIGHT * (evidence - *score)).clamp(-1.0, 1.0);
        };
        update(&mut self.formality_score, obs.formality);
        update(&mut self.brevity_score, obs.brevity);
        update(&mut self.contraction_preference, obs.contractions);
        update(&mut self.trailing_period_preference, obs.period);
        update(&mut self.exclamation_preference, obs.exclamation);
        update(
            &mut self.greeting_signoff_preference,
            Some(obs.greeting_signoff),
        );
        self.sample_count = self.sample_count.saturating_add(1);
        self.updated_at_ms = now_ms;
    }

    pub fn badges(&self) -> Vec<&'static str> {
        if self.sample_count < MIN_SAMPLES {
            return Vec::new();
        }
        let mut badges = Vec::new();
        for (score, low, high) in [
            (self.formality_score, "Casual", "Formal"),
            (self.brevity_score, "Concise", "Detailed"),
            (
                self.contraction_preference,
                "Avoids contractions",
                "Uses contractions",
            ),
            (
                self.trailing_period_preference,
                "Omits trailing periods on short messages",
                "Keeps trailing periods on short messages",
            ),
            (
                self.exclamation_preference,
                "Avoids exclamation marks",
                "Uses exclamation marks",
            ),
        ] {
            if score <= -0.4 {
                badges.push(low);
            } else if score >= 0.4 {
                badges.push(high);
            }
        }
        if self.greeting_signoff_preference >= 0.65 {
            badges.push("Uses greetings or sign-offs when appropriate");
        }
        badges
    }

    pub fn prompt_guidance(&self) -> Option<String> {
        let badges = self.badges();
        (!badges.is_empty()).then(|| format!(
            "User's usual register in this app: {}. Stay faithful to the meaning and facts. Preserve explicit wording and formatting instructions.",
            badges.join(", ").to_ascii_lowercase()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_sentence_has_distinct_registers() {
        let mut slack = AppToneProfile::default();
        let mut mail = AppToneProfile::default();
        for now in 0..MIN_SAMPLES {
            let sentence = "I will send the draft later today.";
            slack.record_observation(
                extract_tone_observation(sentence, Some("Hey, I'll send it today")),
                now.into(),
            );
            mail.record_observation(
                extract_tone_observation(
                    sentence,
                    Some("Dear Sam, I will send the draft later today."),
                ),
                now.into(),
            );
        }
        assert!(slack
            .prompt_guidance()
            .unwrap()
            .contains("casual, concise, uses contractions"));
        assert!(mail
            .prompt_guidance()
            .unwrap()
            .contains("formal, detailed, avoids contractions"));
    }

    #[test]
    fn needs_three_samples() {
        let mut profile = AppToneProfile::default();
        for now in 0..MIN_SAMPLES - 1 {
            profile.record_observation(
                extract_tone_observation("Hey, I'll send it.", None),
                now.into(),
            );
            assert!(profile.prompt_guidance().is_none());
        }
    }

    #[test]
    fn one_strong_example_among_neutral_samples_is_insufficient() {
        let mut profile = AppToneProfile::default();
        profile.record_observation(extract_tone_observation("Hey, I'll send it!", None), 1);
        for now in 2..=3 {
            profile.record_observation(extract_tone_observation("Tomorrow?", None), now);
        }
        assert!(profile.prompt_guidance().is_none());
    }

    #[test]
    fn edits_move_scores() {
        let delivered = "I can't send the complete draft this afternoon.";
        let mut profile = AppToneProfile::default();
        profile.record_observation(extract_tone_observation(delivered, None), 1);
        let prior_period = profile.trailing_period_preference;
        let prior_contractions = profile.contraction_preference;
        profile.record_observation(
            extract_tone_observation(delivered, Some("I cannot send it")),
            2,
        );
        assert!(profile.trailing_period_preference < prior_period);
        assert!(profile.contraction_preference < prior_contractions);
        assert!(profile.brevity_score < 0.0);
    }

    #[test]
    fn serialized_profile_contains_only_numeric_fields() {
        let mut profile = AppToneProfile::default();
        profile.record_observation(
            extract_tone_observation("Private draft", Some("Private revision")),
            1,
        );
        let value = serde_json::to_value(profile).unwrap();
        let fields = value.as_object().unwrap();
        assert_eq!(fields.len(), 8);
        assert!(fields.values().all(serde_json::Value::is_number));
    }
}
