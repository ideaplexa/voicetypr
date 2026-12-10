//! Parakeet's SentencePiece vocabulary has no piece for some characters (brackets,
//! quotation marks, dashes), so the decoder can emit its unknown-token id there.
//! parakeet-rs 0.3.8 keeps that id in its text as `<unk>`, and the own runtime renders
//! it as SentencePiece's `⁇`. Neither is something the speaker said, so both are
//! removed the way NeMo's decode skips special tokens. The V3 vocabulary has no piece
//! containing `<`, `>` or `⁇`, so these exact strings can only come from that id.
use super::slot::Output;

const MARKERS: [&str; 2] = ["<unk>", "\u{2047}"];

pub(super) fn without_unknown_tokens(output: Output) -> Output {
    if !contains_marker(&output.text) && !output.words.iter().any(|w| contains_marker(&w.text)) {
        return output;
    }
    Output {
        text: strip(&output.text),
        words: output
            .words
            .into_iter()
            .filter_map(|mut word| {
                word.text = strip(&word.text);
                (!word.text.is_empty()).then_some(word)
            })
            .collect(),
    }
}

fn contains_marker(text: &str) -> bool {
    MARKERS.iter().any(|marker| text.contains(marker))
}

fn strip(text: &str) -> String {
    let mut out = text.to_owned();
    for marker in MARKERS {
        out = out.replace(marker, "");
    }
    out.split(' ')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    use super::super::chunking::SAMPLE_RATE;
    use super::super::slot::{Model, Slot, Word};
    use super::*;

    fn word(text: &str, start: f32, end: f32) -> Word {
        Word {
            text: text.into(),
            start,
            end,
        }
    }

    /// parakeet-rs 0.3.8 `TimestampMode::Words` output for a decode that emitted the
    /// unknown id around "(FTIR)" and for a spoken dash, as Ultra does on FLEURS.
    struct UnkDecode;
    impl Model for UnkDecode {
        fn transcribe_chunk(&mut self, _: &[f32]) -> Result<Output, String> {
            Ok(Output {
                text: "infrared spectroscopy <unk>FTIR<unk>. He said <unk> that".into(),
                words: vec![
                    word("infrared", 0.08, 0.48),
                    word("spectroscopy", 0.56, 1.2),
                    word("<unk>FTIR<unk>", 1.28, 1.92),
                    word(".", 1.92, 2.0),
                    word("He", 2.32, 2.4),
                    word("said", 2.48, 2.72),
                    word("<unk>", 2.8, 2.88),
                    word("that", 2.96, 3.2),
                ],
            })
        }
    }

    fn wav(seconds: usize) -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::new().unwrap();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: SAMPLE_RATE as u32,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(file.path(), spec).unwrap();
        for _ in 0..seconds * SAMPLE_RATE {
            writer.write_sample(100i16).unwrap();
        }
        writer.finalize().unwrap();
        file
    }

    #[tokio::test]
    async fn parakeet_text_never_contains_unk_token() {
        let slot = Slot::new(|_| Ok(UnkDecode));
        let cancel = Arc::new(AtomicBool::new(false));
        slot.load("model".into(), Arc::clone(&cancel))
            .await
            .unwrap();
        let admitted = slot.admit(Path::new("model"), &cancel).unwrap();
        let file = wav(4);
        let (output, _, ()) = slot
            .transcribe_wav_described(admitted, file.path().into(), cancel, |_| ())
            .await
            .unwrap();

        assert_eq!(output.text, "infrared spectroscopy FTIR. He said that");
        assert_eq!(
            output.words,
            vec![
                word("infrared", 0.08, 0.48),
                word("spectroscopy", 0.56, 1.2),
                word("FTIR", 1.28, 1.92),
                word(".", 1.92, 2.0),
                word("He", 2.32, 2.4),
                word("said", 2.48, 2.72),
                word("that", 2.96, 3.2),
            ]
        );
    }

    #[test]
    fn unk_strip_does_not_touch_real_angle_bracket_text() {
        let code = Output {
            text: "if a < b return <div> and <unknown>  x".into(),
            words: vec![word("<", 0.4, 0.5), word("<div>", 1.0, 1.4)],
        };
        assert_eq!(without_unknown_tokens(code.clone()), code);

        let mixed = without_unknown_tokens(Output {
            text: "a < b<unk> and <div>".into(),
            words: vec![word("<", 0.4, 0.5), word("b<unk>", 0.6, 0.7)],
        });
        assert_eq!(mixed.text, "a < b and <div>");
        assert_eq!(mixed.words, vec![word("<", 0.4, 0.5), word("b", 0.6, 0.7)]);
    }

    #[test]
    fn own_runtime_unknown_surface_is_removed() {
        let output = without_unknown_tokens(Output {
            text: "He said \u{2047} that".into(),
            words: vec![
                word("said", 0.2, 0.4),
                word("\u{2047}", 0.5, 0.6),
                word("that", 0.7, 0.9),
            ],
        });
        assert_eq!(output.text, "He said that");
        assert_eq!(
            output.words,
            vec![word("said", 0.2, 0.4), word("that", 0.7, 0.9)]
        );
    }
}
