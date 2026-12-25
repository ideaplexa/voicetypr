//! Microphone listing through CoreAudio property reads only.
//!
//! cpal 0.16's `input_devices()` creates and configures a HAL AudioUnit on every
//! device to ask whether it takes input, which the device watcher cannot afford
//! to pay every 1.5 s. Names, order and the input test mirror cpal so a listed
//! microphone can still be found by `cpal::Device::name()`.

use std::ffi::{c_void, CStr};
use std::mem::{offset_of, size_of};
use std::ptr;

use coreaudio_sys::{
    kAudioDevicePropertyAvailableNominalSampleRates, kAudioDevicePropertyDeviceNameCFString,
    kAudioDevicePropertyStreamConfiguration, kAudioHardwarePropertyDevices,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal,
    kAudioObjectPropertyScopeInput, kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject,
    kCFStringEncodingUTF8, AudioBuffer, AudioBufferList, AudioObjectGetPropertyData,
    AudioObjectGetPropertyDataSize, AudioObjectID, AudioObjectPropertyAddress, AudioValueRange,
    CFRelease, CFStringGetCString, CFStringGetLength, CFStringGetMaximumSizeForEncoding,
    CFStringRef,
};

use super::recorder::AudioRecorder;

impl AudioRecorder {
    pub fn get_devices() -> Vec<String> {
        property_words(
            kAudioObjectSystemObject,
            &address(
                kAudioHardwarePropertyDevices,
                kAudioObjectPropertyScopeGlobal,
            ),
        )
        .map(|(words, len)| {
            // The device list is a packed array of 32-bit object ids.
            as_bytes(&words, len)
                .chunks_exact(size_of::<AudioObjectID>())
                .filter_map(|id| id.try_into().ok().map(AudioObjectID::from_ne_bytes))
                .filter(|&device| has_input(device))
                .filter_map(device_name)
                .collect()
        })
        .unwrap_or_default()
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

/// A variable-sized property in 8-byte aligned storage, with its length in bytes.
fn property_words(
    object: AudioObjectID,
    address: &AudioObjectPropertyAddress,
) -> Option<(Vec<u64>, usize)> {
    let reported = property_size(object, address)? as usize;
    let mut words = vec![0u64; reported.div_ceil(size_of::<u64>())];
    if words.is_empty() {
        return Some((words, 0));
    }
    let mut size = reported as u32;
    // SAFETY: `words` holds at least `size` writable bytes, and CoreAudio writes
    // no more than the `size` it is given.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            address,
            0,
            ptr::null(),
            &mut size,
            words.as_mut_ptr().cast::<c_void>(),
        )
    };
    (status == 0).then_some((words, reported.min(size as usize)))
}

fn as_bytes(words: &[u64], len: usize) -> &[u8] {
    let len = len.min(std::mem::size_of_val(words));
    // SAFETY: `len` is within the initialized `words` allocation, and every byte
    // of a `u64` is a valid `u8`.
    unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), len) }
}

/// Total channels of an `AudioBufferList`, or `None` if the bytes are too short
/// for the buffers they claim or the total overflows.
fn input_channels(list: &[u8]) -> Option<u32> {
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

/// cpal also requires at least one sample rate, and an AudioUnit that accepts
/// the device. Only the latter is skipped here.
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
    property_size(device, &rates).is_some_and(|size| size as usize >= size_of::<AudioValueRange>())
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
    if status != 0 || name.is_null() {
        return None;
    }
    let owned = cf_string(name);
    // SAFETY: `name` is non-null and was returned retained; released exactly once.
    unsafe { CFRelease(name.cast()) };
    owned
}

fn cf_string(string: CFStringRef) -> Option<String> {
    // SAFETY: the caller passes a live, non-null CFString.
    let capacity = unsafe {
        CFStringGetMaximumSizeForEncoding(CFStringGetLength(string), kCFStringEncodingUTF8)
    };
    let capacity = usize::try_from(capacity).ok()?.checked_add(1)?;
    let mut buffer = vec![0u8; capacity];
    // SAFETY: `string` is live and `buffer` has the `capacity` bytes passed.
    let converted = unsafe {
        CFStringGetCString(
            string,
            buffer.as_mut_ptr().cast(),
            capacity as _,
            kCFStringEncodingUTF8,
        )
    };
    if converted == 0 {
        return None;
    }
    CStr::from_bytes_until_nul(&buffer)
        .ok()?
        .to_str()
        .ok()
        .map(str::to_owned)
}

#[cfg(test)]
#[path = "macos_devices_tests.rs"]
mod tests;
