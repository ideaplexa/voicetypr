use audioadapter_buffers::direct::SequentialSlice;
use rubato::{Fft, FixedSync, Resampler};

pub use voicetypr_cloud_stt::resampler::StreamingResampler;

/// Resample audio from any sample rate to 16kHz for Whisper.
///
/// Uses rubato's FFT-based synchronous resampler with `process_all_into_buffer`,
/// which handles arbitrary-length clips in a single call — including chunking,
/// partial tails, and internal delay buffer flushing. This eliminates tail-sample
/// loss that occurred with manual single-shot `process_into_buffer` calls.
pub fn resample_to_16khz(input: &[f32], input_sample_rate: u32) -> Result<Vec<f32>, String> {
    resample(input, input_sample_rate, 16_000)
}

/// Resample mono audio between any two rates, as [`resample_to_16khz`] does.
pub fn resample(
    input: &[f32],
    input_sample_rate: u32,
    output_rate: u32,
) -> Result<Vec<f32>, String> {
    if input_sample_rate == output_rate {
        log::debug!("Audio already at {output_rate} Hz, no resampling needed");
        return Ok(input.to_vec());
    }

    log::info!(
        "Resampling audio from {} Hz to {} Hz",
        input_sample_rate,
        output_rate
    );

    // Fft resampler: fast, always best quality for fixed-ratio offline resampling.
    // FixedSync::Both lets rubato pick optimal chunk sizes for the ratio.
    let mut resampler = Fft::<f32>::new(
        input_sample_rate as usize,
        output_rate as usize,
        1024, // Internal processing block size; process_all_into_buffer handles any input length
        1,    // sub_chunks
        1,    // mono
        FixedSync::Both,
    )
    .map_err(|e| format!("Failed to create resampler: {:?}", e))?;

    // Allocate output buffer sized by the resampler's own calculation.
    let out_len = resampler.process_all_needed_output_len(input.len());
    let mut output = vec![0.0f32; out_len];

    // Wrap input/output in audioadapter slices (1 channel = mono).
    let input_adapter = SequentialSlice::new(input, 1, input.len())
        .map_err(|e| format!("Failed to create input adapter: {:?}", e))?;
    let mut output_adapter = SequentialSlice::new_mut(&mut output, 1, out_len)
        .map_err(|e| format!("Failed to create output adapter: {:?}", e))?;

    // Single call handles chunking, partial tails, and delay buffer flush.
    let (_in_frames, out_frames) = resampler
        .process_all_into_buffer(&input_adapter, &mut output_adapter, input.len(), None)
        .map_err(|e| format!("Resampling failed: {:?}", e))?;

    output.truncate(out_frames);

    log::info!(
        "Resampled {} samples to {} samples (ratio: {:.4})",
        input.len(),
        output.len(),
        output_rate as f64 / input_sample_rate as f64
    );

    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resample_identity() {
        let input = vec![0.5f32; 16_000];
        let result = resample_to_16khz(&input, 16_000).unwrap();
        assert_eq!(input.len(), result.len());
    }

    #[test]
    fn test_resample_48khz_to_16khz() {
        let input = vec![0.5f32; 48_000];
        let result = resample_to_16khz(&input, 48_000).unwrap();
        let expected = (input.len() as f64 * 16_000.0 / 48_000.0).ceil() as usize;
        assert!(
            result.len() >= expected,
            "Expected at least {} output samples, got {}",
            expected,
            result.len()
        );
    }

    #[test]
    fn test_resample_24khz_to_16khz() {
        let input = vec![0.5f32; 24_000];
        let result = resample_to_16khz(&input, 24_000).unwrap();
        let expected = (input.len() as f64 * 16_000.0 / 24_000.0).ceil() as usize;
        assert!(
            result.len() >= expected,
            "Expected at least {} output samples, got {}",
            expected,
            result.len()
        );
    }

    #[test]
    fn test_resample_no_tail_loss_48khz() {
        // 5-second 48kHz sine wave — must not lose tail samples
        let sample_rate = 48_000u32;
        let num_samples = sample_rate as usize * 5;
        let input: Vec<f32> = (0..num_samples)
            .map(|i| {
                let t = i as f32 / sample_rate as f32;
                (2.0 * std::f32::consts::PI * 440.0 * t).sin()
            })
            .collect();

        let result = resample_to_16khz(&input, sample_rate).unwrap();
        let expected_min = (num_samples as f64 * 16_000.0 / sample_rate as f64).ceil() as usize;
        assert!(
            result.len() >= expected_min,
            "Expected at least {} output samples, got {} — tail loss detected",
            expected_min,
            result.len()
        );
    }

    #[test]
    fn test_resample_no_tail_loss_44100hz() {
        // 3-second 44.1kHz signal — must not lose tail samples
        let sample_rate = 44_100u32;
        let num_samples = sample_rate as usize * 3;
        let input: Vec<f32> = (0..num_samples)
            .map(|i| {
                let t = i as f32 / sample_rate as f32;
                (2.0 * std::f32::consts::PI * 440.0 * t).sin()
            })
            .collect();

        let result = resample_to_16khz(&input, sample_rate).unwrap();
        let expected_min = (num_samples as f64 * 16_000.0 / sample_rate as f64).ceil() as usize;
        assert!(
            result.len() >= expected_min,
            "Expected at least {} output samples, got {} — tail loss detected",
            expected_min,
            result.len()
        );
    }

    #[test]
    fn test_resample_short_input() {
        // 100 samples at 48kHz — must produce output
        let input: Vec<f32> = (0..100).map(|i| i as f32 * 0.01).collect();
        let result = resample_to_16khz(&input, 48_000).unwrap();
        assert!(!result.is_empty(), "Short input must produce some output");
        let expected_min = (100_f64 * 16_000.0 / 48_000.0).ceil() as usize;
        assert!(
            result.len() >= expected_min,
            "Expected at least {} output samples, got {}",
            expected_min,
            result.len()
        );
    }

    #[test]
    fn test_resample_tail_content_preserved() {
        // Last 10% has 9x amplitude — tail must survive resampling
        let sample_rate = 48_000u32;
        let num_samples = 48_000usize;
        let boundary = (num_samples as f64 * 0.9) as usize;

        let input: Vec<f32> = (0..num_samples)
            .map(|i| {
                let amp = if i < boundary { 0.1f32 } else { 0.9f32 };
                amp * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sample_rate as f32).sin()
            })
            .collect();

        let result = resample_to_16khz(&input, sample_rate).unwrap();

        let output_boundary = (result.len() as f64 * 0.9) as usize;
        let head = &result[..output_boundary];
        let tail = &result[output_boundary..];

        let head_rms = (head.iter().map(|x| x * x).sum::<f32>() / head.len() as f32).sqrt();
        let tail_rms = (tail.iter().map(|x| x * x).sum::<f32>() / tail.len() as f32).sqrt();

        assert!(
            tail_rms > head_rms * 3.0,
            "Tail RMS ({:.4}) should be much higher than head RMS ({:.4}) — last 10% was lost",
            tail_rms,
            head_rms
        );
    }

    #[test]
    fn streaming_resampler_matches_batch_length() {
        // 1 s of 48 kHz sine -> ~16000 output samples, within the same rounding
        // as the batch path.
        let sr = 48_000u32;
        let n = sr as usize;
        let input: Vec<f32> = (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.5)
            .collect();

        let batch = resample_to_16khz(&input, sr).unwrap();
        let mut stream = StreamingResampler::new(sr as usize).unwrap();
        let mut out = stream.push(&input).unwrap();
        out.extend(stream.finish().unwrap());

        let expected = (n as f64 * 16_000.0 / sr as f64).ceil() as usize;
        assert!(
            (out.len() as i64 - expected as i64).abs() <= 1,
            "streaming len {} should match expected {} within 1",
            out.len(),
            expected
        );
        assert!(
            (batch.len() as i64 - out.len() as i64).abs() <= 2,
            "streaming len {} should match batch len {} within 2",
            out.len(),
            batch.len()
        );
    }

    #[test]
    fn streaming_resampler_handles_tiny_chunks() {
        // Feed 48 kHz input 7 samples at a time — must still produce full output
        // and the leading latency must be trimmed (no all-silence result).
        let sr = 48_000u32;
        let n = sr as usize;
        let input: Vec<f32> = (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.5 + 0.1)
            .collect();

        let mut stream = StreamingResampler::new(sr as usize).unwrap();
        let mut out = Vec::new();
        for chunk in input.chunks(7) {
            out.extend(stream.push(chunk).unwrap());
        }
        out.extend(stream.finish().unwrap());

        let expected = (n as f64 * 16_000.0 / sr as f64).ceil() as usize;
        assert!(
            (out.len() as i64 - expected as i64).abs() <= 1,
            "chunked streaming len {} should match expected {}",
            out.len(),
            expected
        );
        assert!(
            !out.iter().all(|&x| x == 0.0),
            "output must not be all silence (latency trim failed)"
        );
    }

    /// Deterministic pseudo-noise, so sample comparisons see broadband content.
    fn noise(len: usize) -> Vec<f32> {
        let mut state = 0x2545_f491u32;
        (0..len)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 16) as f32 / 65_536.0 - 0.5
            })
            .collect()
    }

    fn stream_in_chunks(input: &[f32], rate: usize, mut size: impl FnMut() -> usize) -> Vec<f32> {
        let mut stream = StreamingResampler::new_with_rate(rate, 24_000).unwrap();
        let mut out = Vec::new();
        let mut offset = 0;
        while offset < input.len() {
            let end = (offset + size().max(1)).min(input.len());
            out.extend(stream.push(&input[offset..end]).unwrap());
            offset = end;
        }
        out.extend(stream.finish().unwrap());
        out
    }

    fn assert_matches_batch(input: &[f32], rate: usize, streamed: &[f32]) {
        let expected = (input.len() * 24_000).div_ceil(rate);
        assert_eq!(streamed.len(), expected, "{rate} Hz, {} in", input.len());
        // rubato's batch path only trims its delay once it has processed a full
        // chunk, so pad the reference with silence and cut to length.
        let mut padded = input.to_vec();
        padded.resize(input.len() + 8_192, 0.0);
        let batch = resample(&padded, rate as u32, 24_000).unwrap();
        for (index, (a, b)) in streamed.iter().zip(&batch[..expected]).enumerate() {
            assert!(
                (a - b).abs() < 1e-4,
                "{rate} Hz, {} in: sample {index} differs: {a} vs {b}",
                input.len()
            );
        }
    }

    #[test]
    fn streaming_24khz_matches_batch_at_every_boundary() {
        for rate in [48_000, 44_100] {
            let chunk = StreamingResampler::new_with_rate(rate, 24_000)
                .unwrap()
                .input_frames_next();
            for len in [
                0,
                1,
                chunk - 1,
                chunk,
                chunk + 1,
                chunk * 3,
                chunk * 7,
                147 * 100,
                rate,
            ] {
                let input = noise(len);
                assert_matches_batch(&input, rate, &stream_in_chunks(&input, rate, || chunk));

                let mut state = len as u64 + 1;
                let fragmented = stream_in_chunks(&input, rate, || {
                    state = state
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1);
                    (state >> 40) as usize % (chunk * 2) + 1
                });
                assert_matches_batch(&input, rate, &fragmented);
            }
        }
    }

    #[test]
    fn streaming_24khz_keeps_a_tail_impulse() {
        for rate in [48_000, 44_100] {
            let mut input = vec![0.0f32; rate / 2 + 13];
            let len = input.len();
            input[len - 8..].fill(0.9);
            let out = stream_in_chunks(&input, rate, || 441);
            assert_matches_batch(&input, rate, &out);
            assert!(out[out.len() - 16..].iter().any(|x| x.abs() > 0.3));
        }
    }

    #[test]
    fn streaming_rejects_zero_and_identity_rates() {
        for (input, output) in [(0, 24_000), (48_000, 0), (24_000, 24_000)] {
            assert!(StreamingResampler::new_with_rate(input, output).is_err());
        }
        assert!(StreamingResampler::new(16_000).is_err());
    }
}
