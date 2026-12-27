use super::*;
use crate::transcription::stream::StreamSessionGate;

const SPEECH: f32 = 0.1;

fn audio(seconds: f32, level: f32) -> Vec<f32> {
    vec![level; (seconds * SAMPLE_RATE as f32) as usize]
}

/// Words at absolute times, as a decode of the planner's current window would
/// time them.
fn hypothesis(planner: &Planner, words: &[(&str, f32)]) -> Output {
    let start = planner.window_start() as f32 / SAMPLE_RATE as f32;
    let words: Vec<Word> = words
        .iter()
        .filter(|(_, at)| *at >= start)
        .map(|(text, at)| Word {
            text: text.to_string(),
            start: at - start,
            end: at - start + 0.4,
        })
        .collect();
    Output {
        text: String::new(),
        words,
    }
}

#[test]
fn a_pass_needs_a_second_of_new_audio_with_speech() {
    let mut planner = Planner::default();
    planner.push(&audio(0.9, SPEECH));
    assert!(!planner.due(), "under the first step");
    planner.push(&audio(0.1, SPEECH));
    assert!(planner.due());

    planner.skipped();
    assert!(!planner.due(), "a skipped pass waits for new audio");
    planner.push(&audio(1.0, SPEECH));
    assert!(planner.due(), "and is retried after it");

    let mut quiet = Planner::default();
    quiet.push(&audio(5.0, 0.0));
    assert!(!quiet.due(), "silence alone is never decoded");
}

#[test]
fn silence_after_speech_allows_only_the_confirming_passes() {
    let mut planner = Planner::default();
    planner.push(&audio(1.0, SPEECH));
    planner.apply(&hypothesis(&planner, &[("hello", 0.1)]));
    for _ in 0..2 {
        planner.push(&audio(1.0, 0.0));
        assert!(planner.due());
        planner.apply(&hypothesis(&planner, &[("hello", 0.1)]));
    }
    planner.push(&audio(10.0, 0.0));
    assert!(!planner.due(), "nothing new was said");
}

#[test]
fn a_slow_pass_rests_twice_its_cost() {
    let mut planner = Planner::default();
    planner.push(&audio(1.0, SPEECH));
    planner.apply(&hypothesis(&planner, &[]));
    planner.rest_after(Duration::from_millis(1_500));
    planner.push(&audio(2.9, SPEECH));
    assert!(!planner.due());
    planner.push(&audio(0.1, SPEECH));
    assert!(planner.due(), "3 s after a 1.5 s pass");
}

#[test]
fn a_word_commits_once_three_passes_agree_and_it_is_clear_of_the_tail() {
    let mut planner = Planner::default();
    let words = [("Hello", 0.2), ("world", 0.8), ("again", 5.2)];
    planner.push(&audio(5.0, SPEECH));
    let first = planner.apply(&hypothesis(&planner, &words)).unwrap();
    assert_eq!(
        (first.committed.as_str(), first.tentative.as_str()),
        ("", "Hello world again")
    );
    planner.push(&audio(1.0, SPEECH));
    assert_eq!(
        planner.apply(&hypothesis(&planner, &words)),
        None,
        "unchanged"
    );
    planner.push(&audio(1.0, SPEECH));
    let third = planner.apply(&hypothesis(&planner, &words)).unwrap();
    assert_eq!(third.committed, "Hello world");
    assert_eq!(
        third.tentative, " again",
        "ending 5.6 s into 7 s, still in the tail"
    );
}

#[test]
fn a_disagreeing_word_stays_tentative_and_marks_join_their_word() {
    let mut planner = Planner::default();
    let mut last = None;
    for second in ["four", "for", "four"] {
        planner.push(&audio(3.0, SPEECH));
        let heard = [("Wait", 0.2), (",", 0.6), (second, 0.9)];
        last = planner.apply(&hypothesis(&planner, &heard)).or(last);
    }
    let partial = last.unwrap();
    assert_eq!(partial.committed, "Wait,");
    assert_eq!(partial.tentative, " four");
}

#[test]
fn a_long_take_stays_bounded_and_committed_text_only_grows() {
    let mut planner = Planner::default();
    // Ten minutes, one distinct word per second.
    let spoken: Vec<(String, f32)> = (0..600)
        .map(|i| (format!("w{i}"), i as f32 + 0.2))
        .collect();
    let spoken: Vec<(&str, f32)> = spoken.iter().map(|(w, at)| (w.as_str(), *at)).collect();
    let mut committed = String::new();
    for second in 1..=600 {
        planner.push(&audio(1.0, SPEECH));
        assert!(planner.window().len() <= MAX_WINDOW);
        let heard: Vec<_> = spoken[..second].to_vec();
        if let Some(partial) = planner.apply(&hypothesis(&planner, &heard)) {
            assert!(StreamSessionGate::assert_committed_monotonic(
                &committed,
                &partial.committed
            ));
            committed = partial.committed;
        }
    }
    let words: Vec<&str> = committed.split(' ').collect();
    assert!(words.len() > 590, "{}", words.len());
    for (index, word) in words.iter().enumerate() {
        assert_eq!(*word, format!("w{index}"), "no gap and no repeat");
    }
}

#[test]
fn a_window_that_never_agrees_still_commits_old_words_and_stays_bounded() {
    let mut planner = Planner::default();
    let mut committed = String::new();
    for pass in 0..60 {
        planner.push(&audio(1.0, SPEECH));
        let word = format!("x{pass}");
        let at = planner.window_start() as f32 / SAMPLE_RATE as f32 + 0.5;
        if let Some(partial) = planner.apply(&hypothesis(&planner, &[(word.as_str(), at)])) {
            assert!(partial.committed.starts_with(&committed));
            committed = partial.committed;
        }
        assert!(planner.window().len() <= MAX_WINDOW);
    }
    assert!(!committed.is_empty());
}

#[test]
fn a_blank_pass_keeps_what_is_shown() {
    let mut planner = Planner::default();
    planner.push(&audio(1.0, SPEECH));
    planner.apply(&hypothesis(&planner, &[("kept", 0.1)]));
    planner.push(&audio(1.0, SPEECH));
    assert_eq!(planner.apply(&Output::default()), None);
}

/// Words with explicit absolute spans, limited to the current window.
fn timed(planner: &Planner, words: &[(&str, f32, f32)]) -> Output {
    let window = planner.window_start() as f32 / SAMPLE_RATE as f32;
    Output {
        text: String::new(),
        words: words
            .iter()
            .filter(|(_, start, _)| *start >= window)
            .map(|(text, start, end)| Word {
                text: text.to_string(),
                start: start - window,
                end: end - window,
            })
            .collect(),
    }
}

/// Runs one pass per hypothesis and returns the last thing shown.
fn passes(planner: &mut Planner, hypotheses: &[&[(&str, f32, f32)]]) -> Partial {
    let mut shown = None;
    for words in hypotheses {
        planner.push(&audio(1.0, SPEECH));
        let output = timed(planner, words);
        shown = planner.apply(&output).or(shown);
    }
    shown.unwrap()
}

#[test]
fn a_quick_repeat_of_the_committed_word_is_kept() {
    let mut planner = Planner::default();
    planner.push(&audio(3.0, SPEECH));
    // At the third pass the first "very" clears the tail and the second does not.
    let early: &[_] = &[("very", 3.8, 3.95), ("very", 4.0, 4.3)];
    let first = passes(&mut planner, &[early, early, early]);
    assert_eq!(
        (first.committed.as_str(), first.tentative.as_str()),
        ("very", " very"),
        "160 ms apart"
    );
    let second = passes(&mut planner, &[early, early]);
    assert_eq!(second.committed, "very very");
}

#[test]
fn a_committed_word_heard_slightly_late_is_not_repeated() {
    let mut planner = Planner::default();
    planner.push(&audio(3.0, SPEECH));
    let heard: &[_] = &[("done", 3.0, 3.3)];
    assert_eq!(
        passes(&mut planner, &[heard, heard, heard]).committed,
        "done"
    );
    let drifted: &[_] = &[("done", 3.2, 3.55), ("now", 3.7, 4.0)];
    let after = passes(&mut planner, &[drifted, drifted, drifted]);
    assert_eq!(after.committed, "done now");
}

#[test]
fn one_earlier_word_never_vouches_for_two() {
    let mut planner = Planner::default();
    planner.push(&audio(5.0, SPEECH));
    let once: &[_] = &[("no", 1.0, 1.15)];
    let twice: &[_] = &[("no", 1.0, 1.15), ("no", 1.16, 1.3)];
    let partial = passes(&mut planner, &[once, once, twice]);
    assert_eq!(
        (partial.committed.as_str(), partial.tentative.as_str()),
        ("no", " no")
    );
}

#[test]
fn repeated_words_survive_every_window_slide() {
    let mut planner = Planner::default();
    // Sixty seconds, every word said twice 160 ms apart.
    let spoken: Vec<(String, f32, f32)> = (0..60)
        .flat_map(|i| {
            let at = i as f32 + 0.3;
            [
                (format!("w{i}"), at, at + 0.15),
                (format!("w{i}"), at + 0.16, at + 0.31),
            ]
        })
        .collect();
    let spoken: Vec<(&str, f32, f32)> = spoken
        .iter()
        .map(|(word, start, end)| (word.as_str(), *start, *end))
        .collect();
    let mut committed = String::new();
    for second in 1..=60 {
        planner.push(&audio(1.0, SPEECH));
        let output = timed(&planner, &spoken[..second * 2]);
        if let Some(partial) = planner.apply(&output) {
            assert!(partial.committed.starts_with(&committed));
            committed = partial.committed;
        }
    }
    let words: Vec<&str> = committed.split(' ').collect();
    assert!(words.len() > 100, "{}", words.len());
    for (index, word) in words.iter().enumerate() {
        assert_eq!(*word, format!("w{}", index / 2), "no gap and no extra");
    }
}
