//! Microphone listing and default-input lookup.
//!
//! On macOS, queries CoreAudio properties directly instead of `cpal 0.16`'s
//! `input_devices()`, which creates and configures a HAL AudioUnit on every
//! device (too expensive for the 1.5 s device watcher and tray rebuilds).
//! Skipping AudioUnit setup means a device whose AudioUnit refuses to open can
//! still be listed (selecting it falls back to the default mic in capture
//! setup, matching disconnected-device fallback), and a device whose input
//! buffer list totals zero channels is excluded. Device names use the same
//! CoreAudio property and scope as `cpal::Device::name()` while properly
//! releasing the retained `CFStringRef`.

use super::recorder::AudioRecorder;

#[cfg(not(target_os = "macos"))]
impl AudioRecorder {
    pub fn get_devices() -> Vec<String> {
        Self::try_get_devices().unwrap_or_default()
    }

    pub(crate) fn try_get_devices() -> Option<Vec<String>> {
        use cpal::traits::{DeviceTrait, HostTrait};
        cpal::default_host()
            .input_devices()
            .ok()
            .map(|devices| devices.filter_map(|device| device.name().ok()).collect())
    }

    pub(crate) fn default_input_device_name() -> Option<String> {
        use cpal::traits::{DeviceTrait, HostTrait};
        cpal::default_host()
            .default_input_device()
            .and_then(|device| device.name().ok())
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::c_void;
    use std::mem::{offset_of, size_of};
    use std::ptr;

    use coreaudio_sys::{
        kAudioDevicePropertyAvailableNominalSampleRates, kAudioDevicePropertyDeviceNameCFString,
        kAudioDevicePropertyStreamConfiguration, kAudioHardwareBadPropertySizeError,
        kAudioHardwarePropertyDefaultInputDevice, kAudioHardwarePropertyDevices,
        kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyScopeInput, kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject,
        kAudioObjectUnknown, AudioBuffer, AudioBufferList, AudioObjectGetPropertyData,
        AudioObjectGetPropertyDataSize, AudioObjectID, AudioObjectPropertyAddress, AudioValueRange,
        CFIndex, CFRange, CFRelease, CFStringGetCharacters, CFStringGetLength, CFStringRef,
    };

    use super::AudioRecorder;

    pub(super) const BAD_PROPERTY_SIZE: i32 = kAudioHardwareBadPropertySizeError as i32;

    impl AudioRecorder {
        pub fn get_devices() -> Vec<String> {
            Self::try_get_devices().unwrap_or_default()
        }

        /// Returns `None` when the system device-list query itself fails, distinguishing
        /// a transient CoreAudio error from a genuinely empty list (`Some([])`).
        pub(crate) fn try_get_devices() -> Option<Vec<String>> {
            let (words, len) = property_words(
                kAudioObjectSystemObject,
                &address(
                    kAudioHardwarePropertyDevices,
                    kAudioObjectPropertyScopeGlobal,
                ),
            )?;
            // The device list is a packed array of 32-bit object ids.
            Some(
                as_bytes(&words, len)
                    .chunks_exact(size_of::<AudioObjectID>())
                    .filter_map(|id| id.try_into().ok().map(AudioObjectID::from_ne_bytes))
                    .filter(|&device| has_input(device))
                    .filter_map(device_name)
                    .collect(),
            )
        }

        /// Reads the default input device name without leaking the retained `CFStringRef`.
        pub(crate) fn default_input_device_name() -> Option<String> {
            let default_address = address(
                kAudioHardwarePropertyDefaultInputDevice,
                kAudioObjectPropertyScopeGlobal,
            );
            let mut device: AudioObjectID = kAudioObjectUnknown;
            let mut size = size_of::<AudioObjectID>() as u32;
            // SAFETY: `device` has room for one `AudioObjectID` and is live for the call.
            let status = unsafe {
                AudioObjectGetPropertyData(
                    kAudioObjectSystemObject,
                    &default_address,
                    0,
                    ptr::null(),
                    &mut size,
                    ptr::from_mut(&mut device).cast::<c_void>(),
                )
            };
            if status != 0
                || (size as usize) < size_of::<AudioObjectID>()
                || device == kAudioObjectUnknown
            {
                return None;
            }
            device_name(device)
        }
    }

    fn address(selector: u32, scope: u32) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress {
            mSelector: selector,
            mScope: scope,
            mElement: kAudioObjectPropertyElementMain,
        }
    }

    fn property_size(object: AudioObjectID, address: &AudioObjectPropertyAddress) -> Option<u32> {
        let mut size: u32 = 0;
        // SAFETY: `address` and `size` are live for the call; no qualifier is passed.
        let status =
            unsafe { AudioObjectGetPropertyDataSize(object, address, 0, ptr::null(), &mut size) };
        (status == 0).then_some(size)
    }

    /// Reads a variable-sized property into 8-byte aligned storage, retrying once
    /// if hotplug grows the property between the size and data queries.
    pub(super) fn read_sized_property(
        mut read_size: impl FnMut() -> Option<u32>,
        mut read_data: impl FnMut(&mut [u64], &mut u32) -> i32,
    ) -> Option<(Vec<u64>, usize)> {
        for attempt in 0..2 {
            let reported = read_size()? as usize;
            let mut words = vec![0u64; reported.div_ceil(size_of::<u64>())];
            if words.is_empty() {
                return Some((words, 0));
            }
            let mut size = reported as u32;
            let status = read_data(&mut words, &mut size);
            if status == 0 {
                return Some((words, reported.min(size as usize)));
            }
            if status != BAD_PROPERTY_SIZE || attempt == 1 {
                return None;
            }
        }
        None
    }

    /// A variable-sized property in 8-byte aligned storage, with its length in bytes.
    fn property_words(
        object: AudioObjectID,
        address: &AudioObjectPropertyAddress,
    ) -> Option<(Vec<u64>, usize)> {
        read_sized_property(
            || property_size(object, address),
            |words, size| {
                // SAFETY: `words` holds at least `*size` writable bytes, and CoreAudio writes
                // no more than the `*size` it is given.
                unsafe {
                    AudioObjectGetPropertyData(
                        object,
                        address,
                        0,
                        ptr::null(),
                        size,
                        words.as_mut_ptr().cast::<c_void>(),
                    )
                }
            },
        )
    }

    pub(super) fn as_bytes(words: &[u64], len: usize) -> &[u8] {
        let len = len.min(std::mem::size_of_val(words));
        // SAFETY: `len` is within the initialized `words` allocation, and every byte
        // of a `u64` is a valid `u8`.
        unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), len) }
    }

    /// Total channels of an `AudioBufferList`, or `None` if the bytes are too short
    /// for the buffers they claim or the total overflows.
    pub(super) fn input_channels(list: &[u8]) -> Option<u32> {
        let read_u32 = |offset: usize| -> Option<u32> {
            let bytes = list.get(offset..offset.checked_add(size_of::<u32>())?)?;
            bytes.try_into().ok().map(u32::from_ne_bytes)
        };
        let count = read_u32(offset_of!(AudioBufferList, mNumberBuffers))? as usize;
        if count == 0 {
            return Some(0);
        }
        let first = offset_of!(AudioBufferList, mBuffers);
        let end = count
            .checked_mul(size_of::<AudioBuffer>())?
            .checked_add(first)?;
        if end > list.len() {
            return None;
        }
        (0..count).try_fold(0u32, |total, index| {
            let buffer = first + index * size_of::<AudioBuffer>();
            total.checked_add(read_u32(buffer + offset_of!(AudioBuffer, mNumberChannels))?)
        })
    }

    /// Requires at least one input channel and at least one readable nominal sample
    /// rate range. Unlike cpal, skips HAL AudioUnit instantiation.
    fn has_input(device: AudioObjectID) -> bool {
        let streams = address(
            kAudioDevicePropertyStreamConfiguration,
            kAudioObjectPropertyScopeInput,
        );
        let channels = property_words(device, &streams)
            .and_then(|(words, len)| input_channels(as_bytes(&words, len)));
        if channels.unwrap_or(0) == 0 {
            return false;
        }
        let rates = address(
            kAudioDevicePropertyAvailableNominalSampleRates,
            kAudioObjectPropertyScopeInput,
        );
        property_words(device, &rates).is_some_and(|(_, len)| len >= size_of::<AudioValueRange>())
    }

    /// Reads the same property, in the same (output) scope, as `cpal::Device::name()`.
    fn device_name(device: AudioObjectID) -> Option<String> {
        let name_address = address(
            kAudioDevicePropertyDeviceNameCFString,
            kAudioObjectPropertyScopeOutput,
        );
        let mut name: CFStringRef = ptr::null();
        let mut size = size_of::<CFStringRef>() as u32;
        // SAFETY: the property writes one CFStringRef into `name`, which has room for it.
        let status = unsafe {
            AudioObjectGetPropertyData(
                device,
                &name_address,
                0,
                ptr::null(),
                &mut size,
                ptr::from_mut(&mut name).cast::<c_void>(),
            )
        };
        if status != 0 || (size as usize) < size_of::<CFStringRef>() || name.is_null() {
            return None;
        }
        // SAFETY: `name` is non-null and valid for the duration of this call; released below.
        let owned = unsafe { cf_string(name) };
        // SAFETY: `name` is non-null and was returned retained; released exactly once.
        unsafe { CFRelease(name.cast()) };
        owned
    }

    /// Converts a live, non-null `CFStringRef` to a Rust `String` without dropping
    /// embedded NUL characters (matching `objc2-core-foundation` / `cpal`).
    ///
    /// # Safety
    /// `string` must be a valid, non-null `CFStringRef` live for the call.
    pub(super) unsafe fn cf_string(string: CFStringRef) -> Option<String> {
        // SAFETY: caller guarantees `string` is a live, non-null CFStringRef.
        let length = unsafe { CFStringGetLength(string) };
        let len = usize::try_from(length).ok()?;
        if len == 0 {
            return Some(String::new());
        }
        let mut units = vec![0u16; len];
        let range = CFRange {
            location: 0 as CFIndex,
            length,
        };
        // SAFETY: `units` has room for `length` UTF-16 code units, matching `range`.
        unsafe { CFStringGetCharacters(string, range, units.as_mut_ptr()) };
        Some(String::from_utf16_lossy(&units))
    }
}

#[cfg(all(test, target_os = "macos"))]
#[path = "input_devices_tests.rs"]
mod tests;
