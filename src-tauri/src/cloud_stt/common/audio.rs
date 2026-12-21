/// Little-endian 16-bit PCM bytes for `pcm_s16le` / `linear16` audio frames.
/// Shared by Soniox RT and Deepgram RT WebSocket streaming.
pub(in crate::cloud_stt) fn samples_to_le_bytes(samples: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}
