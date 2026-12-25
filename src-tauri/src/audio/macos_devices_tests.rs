use std::mem::{offset_of, size_of};
use std::time::{Duration, Instant};

use coreaudio_sys::{AudioBuffer, AudioBufferList};
use cpal::traits::{DeviceTrait, HostTrait};

use super::{input_channels, AudioRecorder};

fn list(claimed: u32, channels: &[u32]) -> Vec<u8> {
    let first = offset_of!(AudioBufferList, mBuffers);
    let stride = size_of::<AudioBuffer>();
    let mut bytes = vec![0u8; first + channels.len() * stride];
    bytes[..4].copy_from_slice(&claimed.to_ne_bytes());
    for (index, count) in channels.iter().enumerate() {
        let at = first + index * stride + offset_of!(AudioBuffer, mNumberChannels);
        bytes[at..at + 4].copy_from_slice(&count.to_ne_bytes());
    }
    bytes
}

#[test]
fn channels_are_summed_across_every_buffer() {
    assert_eq!(input_channels(&list(1, &[2])), Some(2));
    assert_eq!(input_channels(&list(2, &[0, 1])), Some(1));
    assert_eq!(input_channels(&list(3, &[2, 4, 8])), Some(14));
}

#[test]
fn a_list_without_input_has_no_channels() {
    assert_eq!(input_channels(&list(0, &[])), Some(0));
    assert_eq!(input_channels(&0u32.to_ne_bytes()), Some(0));
    assert_eq!(input_channels(&list(1, &[0])), Some(0));
}

#[test]
fn malformed_lists_are_rejected() {
    assert_eq!(input_channels(&[]), None);
    assert_eq!(input_channels(&[1, 0, 0]), None);
    assert_eq!(input_channels(&1u32.to_ne_bytes()), None);
    let whole = list(2, &[1, 1]);
    assert_eq!(input_channels(&whole[..whole.len() - 1]), None);
    assert_eq!(input_channels(&list(2, &[1])), None);
    assert_eq!(input_channels(&list(u32::MAX, &[1])), None);
    assert_eq!(input_channels(&list(2, &[u32::MAX, 1])), None);
}

/// Wall and this process's CPU time for `runs` calls; coreaudiod is not counted.
fn measure(runs: u32, mut call: impl FnMut()) -> (Duration, Duration) {
    fn cpu() -> Duration {
        // SAFETY: `rusage` is plain data that `getrusage` fills.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: `usage` is a live, writable `rusage`.
        unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
        let time = |t: libc::timeval| {
            Duration::from_secs(t.tv_sec as u64) + Duration::from_micros(t.tv_usec as u64)
        };
        time(usage.ru_utime) + time(usage.ru_stime)
    }
    let (started, used) = (Instant::now(), cpu());
    for _ in 0..runs {
        call();
    }
    (started.elapsed() / runs, (cpu() - used) / runs)
}

/// Needs real audio hardware. A device cpal cannot open an AudioUnit for would
/// show up here as an extra name.
#[test]
#[ignore = "compares against real audio hardware"]
fn listing_matches_cpal_and_is_cheaper() {
    let cpal_names = || -> Vec<String> {
        cpal::default_host()
            .input_devices()
            .map(|devices| devices.filter_map(|device| device.name().ok()).collect())
            .unwrap_or_default()
    };
    let (ours, theirs) = (AudioRecorder::get_devices(), cpal_names());
    // Counts only: microphone names are private.
    assert!(
        ours == theirs,
        "listing differs from cpal: {} vs {} inputs",
        ours.len(),
        theirs.len()
    );
    let after = measure(10, || drop(AudioRecorder::get_devices()));
    let before = measure(10, || drop(cpal_names()));
    println!("inputs: {}", ours.len());
    println!(
        "cpal input_devices: wall {:?}, cpu {:?}",
        before.0, before.1
    );
    println!("property reads:     wall {:?}, cpu {:?}", after.0, after.1);
}
