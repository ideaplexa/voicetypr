use super::capture::push_mono;
use super::detector::{
    hop_probabilities, Blocks, Counts, Detector, PreRoll, END_SILENCE_MS, HOP, ONSET_MS, RATE,
    THRESHOLDS, WINDOW,
};
use super::listener::{load_counts, save_counts};
use std::sync::atomic::{AtomicU64, Ordering};

const WINDOW_MS: u32 = 32;

fn feed(detector: &mut Detector, counts: &mut Counts, probability: f32, ms: u32) {
    for _ in 0..ms / WINDOW_MS {
        detector.window(probability, counts);
    }
}

#[test]
fn voice_must_last_the_onset_before_a_take_would_start() {
    let mut detector = Detector::new();
    let mut counts = Counts::default();
    feed(&mut detector, &mut counts, 0.95, ONSET_MS - WINDOW_MS);
    assert_eq!(counts.would_start, [0; THRESHOLDS.len()]);
    feed(&mut detector, &mut counts, 0.95, WINDOW_MS);
    assert_eq!(counts.would_start, [1; THRESHOLDS.len()]);
}

#[test]
fn a_short_burst_counts_nothing_and_rearms() {
    let mut detector = Detector::new();
    let mut counts = Counts::default();
    for _ in 0..20 {
        feed(&mut detector, &mut counts, 0.95, ONSET_MS - WINDOW_MS);
        feed(&mut detector, &mut counts, 0.0, WINDOW_MS);
    }
    assert_eq!(counts.would_start, [0; THRESHOLDS.len()]);
}

#[test]
fn each_threshold_counts_on_its_own() {
    let mut detector = Detector::new();
    let mut counts = Counts::default();
    feed(&mut detector, &mut counts, 0.6, ONSET_MS);
    assert_eq!(counts.would_start, [1, 1, 0, 0]);
}

#[test]
fn a_would_be_take_ends_after_the_silence_and_can_start_again() {
    let mut detector = Detector::new();
    let mut counts = Counts::default();
    feed(&mut detector, &mut counts, 0.95, ONSET_MS);
    feed(&mut detector, &mut counts, 0.0, END_SILENCE_MS - WINDOW_MS);
    feed(&mut detector, &mut counts, 0.95, ONSET_MS);
    assert_eq!(
        counts.would_start,
        [1; THRESHOLDS.len()],
        "a pause shorter than the end silence keeps the take"
    );
    feed(&mut detector, &mut counts, 0.0, END_SILENCE_MS);
    feed(&mut detector, &mut counts, 0.95, ONSET_MS);
    assert_eq!(counts.would_start, [2; THRESHOLDS.len()]);
    assert_eq!(
        counts.would_record_ms,
        [u64::from(3 * ONSET_MS + 2 * END_SILENCE_MS - WINDOW_MS); THRESHOLDS.len()]
    );
}

#[test]
fn voice_on_both_sides_of_a_gap_never_joins_into_a_start() {
    let mut detector = Detector::new();
    let mut counts = Counts::default();
    feed(&mut detector, &mut counts, 0.95, ONSET_MS - WINDOW_MS);
    detector.rearm();
    feed(&mut detector, &mut counts, 0.95, WINDOW_MS);
    assert_eq!(counts.would_start, [0; THRESHOLDS.len()]);
    assert_eq!(counts.listened_ms, u64::from(ONSET_MS));
}

#[test]
fn the_pre_roll_keeps_one_second_and_no_more() {
    let mut pre_roll = PreRoll::new();
    pre_roll.push(&vec![0.1; RATE / 2]);
    assert_eq!(pre_roll.len(), RATE / 2);
    pre_roll.push(&vec![0.2; RATE * 3]);
    assert_eq!(pre_roll.len(), RATE);
    pre_roll.clear();
    assert_eq!(pre_roll.len(), 0);
}

#[test]
fn every_hop_is_scored_once_with_its_context_before_it() {
    let mut blocks = Blocks::new();
    let audio: Vec<f32> = (0..HOP * 6).map(|i| i as f32).collect();
    blocks.push(&audio[..HOP - 1]);
    assert!(blocks.next_block().is_none());
    blocks.push(&audio[HOP - 1..]);
    let mut scored_tails = Vec::new();
    while let Some(block) = blocks.next_block() {
        assert_eq!(block.len() % WINDOW, 0);
        assert!(block.len() <= 4 * HOP);
        scored_tails.push(block[block.len() - HOP..].to_vec());
        let windows = vec![0.0_f32; block.len() / WINDOW];
        assert_eq!(hop_probabilities(&windows).len(), HOP / WINDOW);
    }
    let rejoined: Vec<f32> = scored_tails.concat();
    assert_eq!(
        rejoined, audio,
        "each sample lands in exactly one scored hop"
    );
}

#[test]
fn the_callback_downmixes_and_counts_a_full_ring_instead_of_waiting() {
    let (mut producer, mut consumer) = rtrb::RingBuffer::<f32>::new(4);
    let dropped = AtomicU64::new(0);
    push_mono(&mut producer, &[0.2_f32, 0.4, -1.0, 1.0], 2, &dropped);
    assert_eq!(consumer.slots(), 2);
    let first = consumer.pop().unwrap();
    assert!((first - 0.3).abs() < 1e-6);
    assert_eq!(consumer.pop().unwrap(), 0.0);
    push_mono(&mut producer, &[0.5_f32; 10], 2, &dropped);
    assert_eq!(dropped.load(Ordering::Relaxed), 1);
    assert_eq!(
        consumer.slots(),
        0,
        "a chunk that does not fit is dropped whole"
    );
}

#[test]
fn counts_add_up_across_launches_and_a_bad_file_starts_from_zero() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(load_counts(dir.path()), Counts::default());
    let mut counts = Counts {
        sessions: 1,
        would_start: [4, 3, 2, 1],
        ..Counts::default()
    };
    save_counts(dir.path(), &counts);
    assert_eq!(load_counts(dir.path()), counts);
    counts.sessions += 1;
    save_counts(dir.path(), &counts);
    assert_eq!(load_counts(dir.path()).sessions, 2);
    std::fs::write(dir.path().join(super::COUNTS_FILE), b"{not json").unwrap();
    assert_eq!(load_counts(dir.path()), Counts::default());
}

#[test]
fn only_the_switch_file_arms_the_listener() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!super::armed(dir.path()));
    std::fs::create_dir(dir.path().join(super::SWITCH_FILE)).unwrap();
    assert!(!super::armed(dir.path()), "a folder is not the switch");
    std::fs::remove_dir(dir.path().join(super::SWITCH_FILE)).unwrap();
    std::fs::write(dir.path().join(super::SWITCH_FILE), b"").unwrap();
    assert!(super::armed(dir.path()));
}

#[test]
fn the_streaming_vad_scores_block_after_block() {
    crate::audio::silero_vad::initialize_logging();
    let mut vad = match crate::audio::silero_vad::StreamingVad::new() {
        Ok(vad) => vad,
        Err("runtime_unsupported") => return, // CPU without the pinned build's features.
        Err(error) => panic!("streaming VAD failed to load: {error}"),
    };
    let mut blocks = Blocks::new();
    blocks.push(&vec![0.0; HOP * 5]);
    let mut scored = 0;
    while let Some(block) = blocks.next_block() {
        let probabilities = vad.score(block).unwrap();
        assert_eq!(probabilities.len(), block.len() / WINDOW);
        assert!(hop_probabilities(probabilities)
            .iter()
            .all(|p| *p < THRESHOLDS[0]));
        scored += 1;
    }
    assert_eq!(scored, 5);
}
