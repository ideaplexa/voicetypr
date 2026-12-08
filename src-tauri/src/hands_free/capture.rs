//! The microphone side. The audio callback only downmixes into a pre-allocated
//! lock-free ring: no allocation, no lock, no blocking. A full ring drops the
//! callback's audio and counts it.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

pub(crate) struct Capture {
    // Dropping the stream closes the microphone.
    _stream: cpal::Stream,
    pub rate: usize,
    pub failed: Arc<AtomicBool>,
}

/// Why the microphone could not be opened. Codes only: a device name never leaves here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenError {
    NoMicrophone,
    Unsupported,
    Failed,
}

impl OpenError {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::NoMicrophone => "no_microphone",
            Self::Unsupported => "unsupported_format",
            Self::Failed => "open_failed",
        }
    }
}

/// Opens the named microphone, or the default one, and returns the ring's reading end.
pub(crate) fn open(
    device_name: Option<&str>,
    dropped: Arc<AtomicU64>,
) -> Result<(Capture, rtrb::Consumer<f32>), OpenError> {
    let host = cpal::default_host();
    let device = match device_name {
        Some(name) => crate::audio::recorder::find_input_device(&host, name)
            .ok()
            .flatten()
            .or_else(|| host.default_input_device()),
        None => host.default_input_device(),
    }
    .ok_or(OpenError::NoMicrophone)?;
    let config = device
        .default_input_config()
        .map_err(|_| OpenError::Failed)?;
    let rate = config.sample_rate().0 as usize;
    let channels = usize::from(config.channels()).max(1);
    let (producer, consumer) = rtrb::RingBuffer::new(rate);
    let failed = Arc::new(AtomicBool::new(false));
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => stream::<f32>(
            &device,
            &config.config(),
            channels,
            producer,
            dropped,
            &failed,
        ),
        cpal::SampleFormat::I16 => stream::<i16>(
            &device,
            &config.config(),
            channels,
            producer,
            dropped,
            &failed,
        ),
        cpal::SampleFormat::U16 => stream::<u16>(
            &device,
            &config.config(),
            channels,
            producer,
            dropped,
            &failed,
        ),
        _ => Err(OpenError::Unsupported),
    }?;
    stream.play().map_err(|_| OpenError::Failed)?;
    Ok((
        Capture {
            _stream: stream,
            rate,
            failed,
        },
        consumer,
    ))
}

fn stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: usize,
    mut producer: rtrb::Producer<f32>,
    dropped: Arc<AtomicU64>,
    failed: &Arc<AtomicBool>,
) -> Result<cpal::Stream, OpenError>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    let failed = failed.clone();
    device
        .build_input_stream(
            config,
            move |data: &[T], _| push_mono(&mut producer, data, channels, &dropped),
            move |_| failed.store(true, Ordering::Relaxed),
            None,
        )
        .map_err(|_| OpenError::Failed)
}

/// The real-time callback body: one bounded write into the ring.
pub(crate) fn push_mono<T>(
    producer: &mut rtrb::Producer<f32>,
    data: &[T],
    channels: usize,
    dropped: &AtomicU64,
) where
    T: cpal::Sample,
    f32: cpal::FromSample<T>,
{
    let frames = data.len() / channels;
    match producer.write_chunk_uninit(frames) {
        Ok(chunk) => {
            chunk.fill_from_iter(data.chunks_exact(channels).map(|frame| {
                frame
                    .iter()
                    .map(|&sample| <f32 as cpal::Sample>::from_sample(sample))
                    .sum::<f32>()
                    / channels as f32
            }));
        }
        Err(_) => {
            dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}
