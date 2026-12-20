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
                        // Convert F32 to I16 with proper clamping to avoid distortion
                        i16_scratch.clear();
                        i16_scratch.extend(data.iter().map(|&sample| f32_to_i16(sample)));

                        // Process audio
                        process_audio(data, &i16_scratch);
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
                        // Convert I16 to F32 for processing
                        f32_scratch.clear();
                        f32_scratch.extend(data.iter().map(|&sample| i16_to_f32(sample)));

                        // Process audio
                        process_audio(&f32_scratch, data);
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
                        // Convert U16 to F32 for processing
                        f32_scratch.clear();
                        f32_scratch.extend(data.iter().map(|&sample| u16_to_f32(sample)));

                        // Convert U16 to I16 for writing
                        i16_scratch.clear();
                        i16_scratch.extend(data.iter().map(|&sample| u16_to_i16(sample)));

                        // Process audio
                        process_audio(&f32_scratch, &i16_scratch);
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
