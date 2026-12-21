use std::time::{Duration, Instant};

use crate::utils::stop_stages::Mark;

use super::clip::{read_clip, speech_end, CLIPS, CLIP_RATE};
use super::paste::pasted;
use super::timeline::{take_line, Timeline};
use crate::commands::text::PasteOutcome;
use crate::recording::queue::HeldReason;

fn at(base: Instant, ms: u64) -> Instant {
    base + Duration::from_millis(ms)
}

fn timeline(base: Instant) -> Timeline {
    Timeline {
        released: at(base, 0),
        handler: Some(at(base, 2)),
        stop_start: at(base, 2),
        recorder_stopped: at(base, 300),
        normalized: at(base, 340),
        queued: at(base, 341),
        engine_done: at(base, 900),
        written: at(base, 905),
        landed: at(base, 906),
        settled: at(base, 926),
        pasted: Some(pasted(&Ok(PasteOutcome::Pasted))),
    }
}

#[test]
fn a_take_line_times_each_stage_between_its_marks() {
    let base = Instant::now();
    let marks: Vec<(Mark, Instant)> = [
        (Mark::StopReceived, 3),
        (Mark::PostRollDone, 253),
        (Mark::DrainDone, 263),
        (Mark::WriterTapJoined, 290),
        (Mark::NormalizeRead, 320),
        (Mark::NormalizeGain, 325),
        (Mark::NormalizeTrim, 330),
        (Mark::EngineAdmitted, 345),
        (Mark::ModelLoadStart, 350),
        (Mark::ModelLoadEnd, 600),
        (Mark::DecodeStart, 610),
        (Mark::DecodeEnd, 700),
        // A Whisper retry decodes again; both count.
        (Mark::DecodeStart, 750),
        (Mark::DecodeEnd, 850),
        (Mark::LeadingSpaceStart, 930),
        (Mark::LeadingSpaceDone, 940),
        (Mark::ClipboardSettleStart, 941),
        (Mark::ClipboardSettleDone, 967),
        (Mark::SendInputSettleStart, 950 + 20),
        (Mark::SendInput, 1_020),
    ]
    .into_iter()
    .map(|(mark, ms)| (mark, at(base, ms)))
    .collect();
    let line = take_line(&timeline(base), &marks);
    assert_eq!(line.hotkey_to_handler_ms, Some(2.0));
    assert_eq!(line.post_roll_ms, Some(250.0));
    assert_eq!(line.drain_ms, Some(10.0));
    assert_eq!(line.writer_tap_join_ms, Some(27.0));
    assert_eq!(line.recorder_stop_ms, Some(298.0));
    assert_eq!(
        (
            line.normalize_read_ms,
            line.normalize_gain_ms,
            line.normalize_trim_ms,
            line.normalize_write_ms,
            line.normalize_ms
        ),
        (Some(20.0), Some(5.0), Some(5.0), Some(10.0), Some(40.0))
    );
    assert_eq!(line.queue_ms, Some(1.0));
    assert_eq!(line.engine_admission_ms, Some(4.0));
    assert_eq!(
        (line.model_load_ms, line.model_cold),
        (Some(250.0), Some(1))
    );
    assert_eq!(line.decode_ms, Some(190.0));
    assert_eq!(line.engine_ms, Some(559.0));
    assert_eq!(line.writing_ms, Some(5.0));
    assert_eq!(line.land_ms, Some(1.0));
    assert_eq!(line.pill_settle_ms, Some(20.0));
    assert_eq!(line.leading_space_ms, Some(10.0));
    assert_eq!(line.clipboard_settle_ms, Some(26.0));
    assert_eq!(line.pre_paste_ms, Some(3.0));
    assert_eq!(line.sendinput_settle_ms, Some(50.0));
    assert_eq!(line.release_to_text_ms, Some(905.0));
    assert_eq!(line.release_to_sendinput_ms, Some(1_020.0));
    assert_eq!(line.pasted, Some(1));
}

#[test]
fn a_warm_take_loads_nothing_and_stages_that_did_not_run_stay_empty() {
    let base = Instant::now();
    let mut times = timeline(base);
    times.handler = None;
    times.pasted = None;
    let marks = [
        (Mark::DecodeStart, at(base, 400)),
        (Mark::DecodeEnd, at(base, 480)),
    ];
    let line = take_line(&times, &marks);
    assert_eq!((line.model_load_ms, line.model_cold), (Some(0.0), Some(0)));
    assert_eq!(line.decode_ms, Some(80.0));
    assert_eq!(line.hotkey_to_handler_ms, None);
    assert_eq!(line.post_roll_ms, None);
    assert_eq!(line.release_to_sendinput_ms, None);
    assert_eq!(line.pasted, None);
}

#[test]
fn a_paste_left_on_the_clipboard_or_held_is_not_pasted() {
    let base = Instant::now();
    for outcome in [
        Ok(PasteOutcome::LeftInClipboard),
        Ok(PasteOutcome::NoPermission),
        Err(HeldReason::NotInFront),
    ] {
        let mut times = timeline(base);
        times.pasted = Some(pasted(&outcome));
        // Keys sent do not make a paste that did not post count.
        let marks = [
            (Mark::SendInputSettleStart, at(base, 960)),
            (Mark::SendInput, at(base, 1_010)),
        ];
        assert_eq!(take_line(&times, &marks).pasted, Some(0));
    }
    assert_eq!(take_line(&timeline(base), &[]).pasted, Some(1));
}

#[test]
fn a_failed_load_and_the_load_that_replaced_it_both_count() {
    let base = Instant::now();
    let marks = [
        (Mark::ModelLoadStart, at(base, 350)),
        (Mark::ModelLoadStart, at(base, 400)),
        (Mark::ModelLoadEnd, at(base, 650)),
    ];
    let line = take_line(&timeline(base), &marks);
    assert_eq!(
        (line.model_load_ms, line.model_cold),
        (Some(300.0), Some(1))
    );
}

#[test]
fn the_line_holds_numbers_and_closed_codes_only() {
    let base = Instant::now();
    let mut line = take_line(&timeline(base), &[]);
    line.engine = "parakeet";
    line.clip = "fleurs-en-5s";
    line.take = 3;
    let value = serde_json::to_value(&line).unwrap();
    for (key, field) in value.as_object().unwrap() {
        match key.as_str() {
            "kind" => assert!(["take", "cli"].contains(&field.as_str().unwrap())),
            "engine" => assert!(["whisper", "parakeet"].contains(&field.as_str().unwrap())),
            "clip" => assert!(CLIPS.iter().any(|(_, code)| Some(*code) == field.as_str())),
            _ => assert!(
                field.is_number() || field.is_null(),
                "{key} is not a number"
            ),
        }
    }
}

#[test]
fn a_clip_that_is_not_pinned_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clip.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: CLIP_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..CLIP_RATE {
        writer.write_sample(((i % 64) as i16 - 32) * 400).unwrap();
    }
    writer.finalize().unwrap();
    let refused = read_clip(&path).err().unwrap();
    assert_eq!(refused, "stop-probe only takes the pinned CI clips");
}

#[test]
fn speech_ends_with_the_last_window_at_the_voice_level() {
    let mut samples = vec![0.0f32; 16_000];
    for sample in &mut samples[3_200..8_000] {
        *sample = 0.1;
    }
    samples[12_000] = 0.0001;
    assert_eq!(speech_end(&samples), Some(Duration::from_millis(500)));
    assert_eq!(speech_end(&vec![0.0f32; 16_000]), None);
}
