use crate::{RecognitionPlan, SampleCoverage};
use std::time::Duration;

pub struct CandidateFinal {
    pub plan: RecognitionPlan,
    /// Contiguous acknowledged prefix, not just the last sample seen.
    pub acknowledged_samples: u64,
    pub drained: bool,
    pub finalized: bool,
    pub text: String,
}

/// Host facts at selection. Both times are relative to the same monotonic origin.
#[derive(Debug, Clone, Copy)]
pub struct AuthorityContext {
    pub cancelled: bool,
    pub superseded: bool,
    pub speech_detected: bool,
    pub elapsed: Duration,
    pub selection_deadline: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorityRejection {
    Cancelled,
    Superseded,
    Late,
    WrongTake,
    StaleGeneration,
    WrongEngine,
    WrongModel,
    WrongLanguage,
    WrongVocabulary,
    WrongAudioTransform,
    DroppedSamples,
    IncompleteCoverage,
    DrainFailed,
    FinalizationFailed,
    EmptyOnSpeech,
}

/// Only a complete, timely final for the exact selected work can be authoritative.
pub fn validate_candidate_final(
    plan: &RecognitionPlan,
    coverage: &SampleCoverage,
    candidate: &CandidateFinal,
    context: AuthorityContext,
) -> Result<(), AuthorityRejection> {
    use AuthorityRejection::*;
    if context.cancelled {
        return Err(Cancelled);
    }
    if context.superseded {
        return Err(Superseded);
    }
    if context.elapsed > context.selection_deadline {
        return Err(Late);
    }
    let actual = &candidate.plan;
    if actual.take_id != plan.take_id {
        return Err(WrongTake);
    }
    if actual.generation != plan.generation {
        return Err(StaleGeneration);
    }
    if actual.engine_id != plan.engine_id {
        return Err(WrongEngine);
    }
    if actual.model_revision != plan.model_revision {
        return Err(WrongModel);
    }
    if actual.language != plan.language {
        return Err(WrongLanguage);
    }
    if actual.vocab_revision != plan.vocab_revision {
        return Err(WrongVocabulary);
    }
    if actual.audio_transform_id != plan.audio_transform_id {
        return Err(WrongAudioTransform);
    }
    if coverage.dropped_samples != 0 {
        return Err(DroppedSamples);
    }
    if coverage.accepted_samples < coverage.cutoff_sample
        || candidate.acknowledged_samples < coverage.cutoff_sample
    {
        return Err(IncompleteCoverage);
    }
    if !candidate.drained {
        return Err(DrainFailed);
    }
    if !candidate.finalized {
        return Err(FinalizationFailed);
    }
    if context.speech_detected && candidate.text.trim().is_empty() {
        return Err(EmptyOnSpeech);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::AuthorityRejection::*;
    use super::*;

    fn fixture() -> (
        RecognitionPlan,
        SampleCoverage,
        CandidateFinal,
        AuthorityContext,
    ) {
        let plan = RecognitionPlan {
            take_id: 1,
            generation: 2,
            engine_id: "whisper".into(),
            model_revision: "base.1".into(),
            language: Some("en".into()),
            vocab_revision: 3,
            audio_transform_id: "normalized.1".into(),
        };
        let coverage = SampleCoverage {
            accepted_samples: 20,
            dropped_samples: 0,
            cutoff_sample: 17,
            sample_rate_hz: 16_000,
            channels: 1,
        };
        let candidate = CandidateFinal {
            plan: plan.clone(),
            acknowledged_samples: 17,
            drained: true,
            finalized: true,
            text: "ready".into(),
        };
        let context = AuthorityContext {
            cancelled: false,
            superseded: false,
            speech_detected: true,
            elapsed: Duration::from_secs(1),
            selection_deadline: Duration::from_secs(1),
        };
        (plan, coverage, candidate, context)
    }

    #[test]
    fn inclusive_cutoff_and_deadline_and_silent_empty_final() {
        let (plan, coverage, mut candidate, mut context) = fixture();
        assert_eq!(
            validate_candidate_final(&plan, &coverage, &candidate, context),
            Ok(())
        );
        candidate.acknowledged_samples = coverage.accepted_samples;
        candidate.text.clear();
        context.speech_detected = false;
        assert_eq!(
            validate_candidate_final(&plan, &coverage, &candidate, context),
            Ok(())
        );
    }

    #[test]
    fn every_plan_field_must_match() {
        let check = |change: fn(&mut RecognitionPlan), expected| {
            let (plan, coverage, mut candidate, context) = fixture();
            change(&mut candidate.plan);
            assert_eq!(
                validate_candidate_final(&plan, &coverage, &candidate, context),
                Err(expected)
            );
        };
        check(|p| p.take_id += 1, WrongTake);
        check(|p| p.generation -= 1, StaleGeneration);
        check(|p| p.engine_id.clear(), WrongEngine);
        check(|p| p.model_revision.clear(), WrongModel);
        check(|p| p.language = None, WrongLanguage);
        check(|p| p.vocab_revision += 1, WrongVocabulary);
        check(|p| p.audio_transform_id.clear(), WrongAudioTransform);
    }

    #[test]
    fn rejects_gaps_and_failed_terminal_steps() {
        let (plan, coverage, candidate, context) = fixture();
        let check = |coverage, candidate: &CandidateFinal, expected| {
            assert_eq!(
                validate_candidate_final(&plan, &coverage, candidate, context),
                Err(expected)
            );
        };
        check(
            SampleCoverage {
                dropped_samples: 1,
                ..coverage
            },
            &candidate,
            DroppedSamples,
        );
        check(
            SampleCoverage {
                accepted_samples: 16,
                ..coverage
            },
            &candidate,
            IncompleteCoverage,
        );
        let mut candidate = candidate;
        candidate.acknowledged_samples = 16;
        check(coverage, &candidate, IncompleteCoverage);
        candidate.acknowledged_samples = 17;
        candidate.drained = false;
        check(coverage, &candidate, DrainFailed);
        candidate.drained = true;
        candidate.finalized = false;
        check(coverage, &candidate, FinalizationFailed);
        candidate.finalized = true;
        candidate.text = " \n\t".into();
        check(coverage, &candidate, EmptyOnSpeech);
    }

    #[test]
    fn live_context_can_veto_an_otherwise_valid_final() {
        let (plan, coverage, candidate, context) = fixture();
        let check = |context, expected| {
            assert_eq!(
                validate_candidate_final(&plan, &coverage, &candidate, context),
                Err(expected)
            );
        };
        check(
            AuthorityContext {
                cancelled: true,
                ..context
            },
            Cancelled,
        );
        check(
            AuthorityContext {
                superseded: true,
                ..context
            },
            Superseded,
        );
        check(
            AuthorityContext {
                elapsed: context.selection_deadline + Duration::from_nanos(1),
                ..context
            },
            Late,
        );
    }
}
