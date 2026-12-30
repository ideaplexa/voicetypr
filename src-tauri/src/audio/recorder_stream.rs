use super::writer::{f32_to_i16, find_input_device, i16_to_f32, u16_to_f32, u16_to_i16};
use crate::audio::file_feed::{CaptureStream, FileFeed, FilePump};
use cpal::traits::{DeviceTrait, HostTrait};
use std::sync::Arc;

pub(super) fn input_device_config(
    file_feed: Option<&Arc<FileFeed>>,
    device_name: Option<String>,
) -> Result<(Option<cpal::Device>, cpal::SupportedStreamConfig), String> {
    let (device, config) = if let Some(feed) = file_feed {
        log::info!("Audio input: a file played as the microphone");
        (None, feed.stream_config())
    } else {
        let host = cpal::default_host();
        let device = if let Some(device_name) = device_name {
            // Try to find the specified device
            find_input_device(&host, &device_name)
                .map_err(|e| format!("Failed to enumerate input devices: {}", e))?
                .ok_or_else(|| {
                    log::warn!(
                        "Specified device '{}' not found, falling back to default",
                        device_name
                    );
                    format!("Device '{}' not found", device_name)
                })
                .or_else(|_| {
                    // Fallback to default device if specified device not found
                    host.default_input_device()
                        .ok_or("No input device available".to_string())
                })?
        } else {
            // Use default device
            host.default_input_device()
                .ok_or("No input device available")?
        };

        let device_name = device.name().unwrap_or_else(|_| "Unknown".to_string());
        log::info!("======================================");
        log::info!("🎤 AUDIO DEVICE SELECTED: {}", device_name);
        log::info!("======================================");

        let config = device.default_input_config().map_err(|e| e.to_string())?;
        (Some(device), config)
    };
    log::info!(
        "Audio config: sample_rate={} Hz, channels={}, format={:?}",
        config.sample_rate().0,
        config.channels(),
        config.sample_format()
    );
    Ok((device, config))
}

/// Convert an F32 callback buffer into `i16_scratch` in bounded chunks so an
/// oversized host callback can never reallocate on the real-time audio thread.
pub(super) fn convert_f32_bounded<F: FnMut(&[f32], &[i16])>(
    data: &[f32],
    i16_scratch: &mut Vec<i16>,
    mut process_audio: F,
) {
    let cap = i16_scratch.capacity();
    if cap == 0 || data.is_empty() {
        return;
    }
    for slice in data.chunks(cap) {
        i16_scratch.clear();
        i16_scratch.extend(slice.iter().map(|&sample| f32_to_i16(sample)));
        process_audio(slice, i16_scratch);
    }
}

/// Convert an I16 callback buffer into `f32_scratch` in bounded chunks so an
/// oversized host callback can never reallocate on the real-time audio thread.
pub(super) fn convert_i16_bounded<F: FnMut(&[f32], &[i16])>(
    data: &[i16],
    f32_scratch: &mut Vec<f32>,
    mut process_audio: F,
) {
    let cap = f32_scratch.capacity();
    if cap == 0 || data.is_empty() {
        return;
    }
    for slice in data.chunks(cap) {
        f32_scratch.clear();
        f32_scratch.extend(slice.iter().map(|&sample| i16_to_f32(sample)));
        process_audio(f32_scratch, slice);
    }
}

/// Convert a U16 callback buffer into `f32_scratch` and `i16_scratch` in
/// bounded chunks so an oversized host callback can never reallocate on the
/// real-time audio thread.
pub(super) fn convert_u16_bounded<F: FnMut(&[f32], &[i16])>(
    data: &[u16],
    f32_scratch: &mut Vec<f32>,
    i16_scratch: &mut Vec<i16>,
    mut process_audio: F,
) {
    let cap = f32_scratch.capacity().min(i16_scratch.capacity());
    if cap == 0 || data.is_empty() {
        return;
    }
    for slice in data.chunks(cap) {
        f32_scratch.clear();
        f32_scratch.extend(slice.iter().map(|&sample| u16_to_f32(sample)));
        i16_scratch.clear();
        i16_scratch.extend(slice.iter().map(|&sample| u16_to_i16(sample)));
        process_audio(f32_scratch, i16_scratch);
    }
}

pub(super) fn build_capture_stream<F, E>(
    device: &Option<cpal::Device>,
    config: &cpal::SupportedStreamConfig,
    file_feed: &mut Option<Arc<FileFeed>>,
    process_audio: F,
    err_fn: E,
    chunk_capacity: usize,
) -> Result<CaptureStream, String>
where
    F: Fn(&[f32], &[i16]) + Send + 'static,
    E: Fn(cpal::StreamError) + Send + 'static,
{
    if let Some(feed) = file_feed.take() {
        return FilePump::new(feed, process_audio).map(CaptureStream::File);
    }
    let device = device.as_ref().ok_or("No input device available")?;
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => {
            let process_audio = process_audio;
            let mut i16_scratch: Vec<i16> = Vec::with_capacity(chunk_capacity);
            device
                .build_input_stream(
                    &config.config(),
                    move |data: &[f32], _: &_| {
                        convert_f32_bounded(data, &mut i16_scratch, &process_audio);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| e.to_string())?
        }
        cpal::SampleFormat::I16 => {
            let process_audio = process_audio;
            let mut f32_scratch: Vec<f32> = Vec::with_capacity(chunk_capacity);
            device
                .build_input_stream(
                    &config.config(),
                    move |data: &[i16], _: &_| {
                        convert_i16_bounded(data, &mut f32_scratch, &process_audio);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| e.to_string())?
        }
        cpal::SampleFormat::U16 => {
            let process_audio = process_audio;
            let mut f32_scratch: Vec<f32> = Vec::with_capacity(chunk_capacity);
            let mut i16_scratch: Vec<i16> = Vec::with_capacity(chunk_capacity);
            device
                .build_input_stream(
                    &config.config(),
                    move |data: &[u16], _: &_| {
                        convert_u16_bounded(
                            data,
                            &mut f32_scratch,
                            &mut i16_scratch,
                            &process_audio,
                        );
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| e.to_string())?
        }
        _ => {
            return Err(format!(
                "Unsupported sample format: {:?}",
                config.sample_format()
            ))
        }
    };
    Ok(CaptureStream::Device(stream))
}
