use super::*;

#[test]
fn only_a_desk_take_with_live_words_opens_a_session() {
    let config = |engine: &str, task: &str| RecordingConfig {
        current_engine: engine.into(),
        transcription_task: task.into(),
        ..super::super::tests::parakeet_config()
    };
    let speech = config("tinyasr", TRANSCRIPTION_TASK_TRANSCRIBE);
    assert!(sink_eligible(true, true, true, false, &speech));
    assert!(
        !sink_eligible(true, true, true, true, &speech),
        "`voicetypr dictate take` stays headless"
    );
    assert!(!sink_eligible(true, true, false, false, &speech));
    assert!(!sink_eligible(false, true, true, false, &speech));
    assert!(!sink_eligible(true, false, true, false, &speech));
    let translate = config("tinyasr", "translate_to_english");
    assert!(!sink_eligible(true, true, true, false, &translate));
    let whisper = config("whisper", TRANSCRIPTION_TASK_TRANSCRIBE);
    assert!(!sink_eligible(true, true, true, false, &whisper));
}
