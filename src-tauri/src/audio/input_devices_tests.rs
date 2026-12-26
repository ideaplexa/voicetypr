use std::mem::{offset_of, size_of};
use std::time::{Duration, Instant};

use coreaudio_sys::{
    kCFAllocatorDefault, AudioBuffer, AudioBufferList, CFIndex, CFRelease,
    CFStringCreateWithCharacters,
};
use cpal::traits::{DeviceTrait, HostTrait};

use super::macos::{as_bytes, cf_string, input_channels, read_sized_property, BAD_PROPERTY_SIZE};
use super::AudioRecorder;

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

#[test]
fn sized_property_retries_once_on_hotplug_growth_and_clamps_shrinks() {
    let mut size_calls = 0;
    let mut data_calls = 0;
    let (words, len) = read_sized_property(
        || {
            size_calls += 1;
            Some(if size_calls == 1 { 4 } else { 8 })
        },
        |buf, size| {
            data_calls += 1;
            if data_calls == 1 {
                BAD_PROPERTY_SIZE
            } else {
                buf[0] = u64::from_ne_bytes([1, 2, 3, 4, 5, 6, 7, 8]);
                *size = 8;
                0
            }
        },
    )
    .expect("retry after bad property size should succeed");
    assert_eq!(size_calls, 2);
    assert_eq!(data_calls, 2);
    assert_eq!(as_bytes(&words, len), &[1, 2, 3, 4, 5, 6, 7, 8]);

    // Shrinking read clamps to the shorter written length.
    let (words, len) = read_sized_property(
        || Some(8),
        |buf, size| {
            buf[0] = u64::from_ne_bytes([9, 8, 7, 6, 5, 4, 3, 2]);
            *size = 4;
            0
        },
    )
    .expect("shrinking read should succeed");
    assert_eq!(as_bytes(&words, len), &[9, 8, 7, 6]);
}

#[test]
fn sized_property_distinguishes_empty_from_errors() {
    let (words, len) =
        read_sized_property(|| Some(0), |_, _| panic!("zero-size read should not fetch"))
            .expect("zero bytes is a valid empty snapshot");
    assert_eq!(len, 0);
    assert!(as_bytes(&words, len).is_empty());

    assert!(read_sized_property(|| None, |_, _| 0).is_none());
    assert!(read_sized_property(|| Some(4), |_, _| BAD_PROPERTY_SIZE).is_none());
    assert!(read_sized_property(|| Some(4), |_, _| -1).is_none());
}

#[test]
fn cf_string_preserves_unicode_embedded_nul_empty_and_long_names() {
    let long_name = "M".repeat(1500);
    let cases = [
        "",
        "MacBook Pro Microphone",
        "Café 🎙️ マイク",
        "abc\0def",
        long_name.as_str(),
    ];
    for expected in cases {
        let utf16: Vec<u16> = expected.encode_utf16().collect();
        // SAFETY: `utf16` is live for the call and holds `utf16.len()` UTF-16 code units.
        let raw = unsafe {
            CFStringCreateWithCharacters(
                kCFAllocatorDefault,
                utf16.as_ptr(),
                utf16.len() as CFIndex,
            )
        };
        assert!(!raw.is_null());
        // SAFETY: `raw` is a live, non-null CFStringRef just created above.
        let actual = unsafe { cf_string(raw) };
        // SAFETY: `raw` was created via Create rule; released once here.
        unsafe { CFRelease(raw.cast()) };
        assert_eq!(actual.as_deref(), Some(expected));
    }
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
    assert!(
        !ours.is_empty(),
        "expected at least one real audio input on hardware test host"
    );
    // Counts only: microphone names are private.
    assert!(
        ours == theirs,
        "listing differs from cpal: {} vs {} inputs",
        ours.len(),
        theirs.len()
    );
    let cpal_default = cpal::default_host()
        .default_input_device()
        .and_then(|device| device.name().ok());
    assert_eq!(AudioRecorder::default_input_device_name(), cpal_default);

    let after = measure(10, || drop(AudioRecorder::get_devices()));
    let before = measure(10, || drop(cpal_names()));
    println!("inputs: {}", ours.len());
    println!(
        "cpal input_devices: wall {:?}, cpu {:?}",
        before.0, before.1
    );
    println!("property reads:     wall {:?}, cpu {:?}", after.0, after.1);
}
