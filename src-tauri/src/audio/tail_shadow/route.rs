use super::Route;

impl Route {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::BuiltIn => "builtin",
            Self::Usb => "usb",
            Self::Bluetooth => "bluetooth",
            Self::OtherWired => "other_wired",
            Self::OtherWireless => "other_wireless",
            Self::Virtual => "virtual",
            Self::Unknown => "unknown",
        }
    }

    /// Step 2 ends the post-roll early only on routes with a short, known capture latency.
    pub(super) const fn short_latency(self) -> bool {
        matches!(self, Self::BuiltIn | Self::Usb | Self::OtherWired)
    }
}

/// CoreAudio `kAudioDevicePropertyTransportType` four-character codes.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(in crate::audio) fn route_for_transport(transport: u32) -> Route {
    match &transport.to_be_bytes() {
        b"bltn" => Route::BuiltIn,
        b"usb " => Route::Usb,
        b"blue" | b"blea" => Route::Bluetooth,
        b"pci " | b"pcie" | b"thun" => Route::OtherWired,
        b"airp" | b"ccwl" => Route::OtherWireless,
        b"virt" | b"grup" | b"fgrp" => Route::Virtual,
        _ => Route::Unknown,
    }
}

#[cfg(target_os = "macos")]
pub(super) fn route_class(microphone: Option<&str>) -> Route {
    use coreaudio_sys::{
        kAudioDevicePropertyDeviceNameCFString, kAudioDevicePropertyTransportType,
        kAudioHardwarePropertyDefaultInputDevice, kAudioHardwarePropertyDevices,
        kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject,
        AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectPropertyAddress,
        CFRelease, CFStringGetCString, CFStringRef,
    };
    const UTF8: u32 = 0x0800_0100;
    let address = |selector| AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let read_u32 = |object: u32, selector| -> Option<u32> {
        let mut value: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: a fixed-size property read into a local u32.
        let status = unsafe {
            AudioObjectGetPropertyData(
                object,
                &address(selector),
                0,
                std::ptr::null(),
                &mut size,
                &mut value as *mut u32 as *mut std::ffi::c_void,
            )
        };
        (status == 0).then_some(value)
    };
    let name_of = |device: u32| -> Option<String> {
        let mut name: CFStringRef = std::ptr::null();
        let mut size = std::mem::size_of::<CFStringRef>() as u32;
        // SAFETY: the property returns one retained CFString, released below.
        unsafe {
            let status = AudioObjectGetPropertyData(
                device,
                &address(kAudioDevicePropertyDeviceNameCFString),
                0,
                std::ptr::null(),
                &mut size,
                &mut name as *mut CFStringRef as *mut std::ffi::c_void,
            );
            if status != 0 || name.is_null() {
                return None;
            }
            let mut buffer = [0 as std::ffi::c_char; 512];
            let ok = CFStringGetCString(name, buffer.as_mut_ptr(), buffer.len() as _, UTF8);
            CFRelease(name as _);
            if ok == 0 {
                return None;
            }
            std::ffi::CStr::from_ptr(buffer.as_ptr())
                .to_str()
                .ok()
                .map(str::to_owned)
        }
    };
    let transport = |device: u32| {
        read_u32(device, kAudioDevicePropertyTransportType)
            .map_or(Route::Unknown, route_for_transport)
    };
    let Some(microphone) = microphone else {
        return read_u32(
            kAudioObjectSystemObject,
            kAudioHardwarePropertyDefaultInputDevice,
        )
        .map_or(Route::Unknown, transport);
    };
    let devices = {
        let devices_address = address(kAudioHardwarePropertyDevices);
        let mut size: u32 = 0;
        // SAFETY: size query for the system device list.
        if unsafe {
            AudioObjectGetPropertyDataSize(
                kAudioObjectSystemObject,
                &devices_address,
                0,
                std::ptr::null(),
                &mut size,
            )
        } != 0
        {
            return Route::Unknown;
        }
        let mut ids = vec![0u32; size as usize / std::mem::size_of::<u32>()];
        let mut size = (ids.len() * std::mem::size_of::<u32>()) as u32;
        // SAFETY: the buffer holds the size the system reported.
        if unsafe {
            AudioObjectGetPropertyData(
                kAudioObjectSystemObject,
                &devices_address,
                0,
                std::ptr::null(),
                &mut size,
                ids.as_mut_ptr() as *mut std::ffi::c_void,
            )
        } != 0
        {
            return Route::Unknown;
        }
        ids.truncate(size as usize / std::mem::size_of::<u32>());
        ids
    };
    let mut routes = devices
        .into_iter()
        .filter(|&device| name_of(device).as_deref() == Some(microphone))
        .map(transport);
    match routes.next() {
        Some(first) if routes.all(|route| route == first) => first,
        _ => Route::Unknown,
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn route_class(_microphone: Option<&str>) -> Route {
    Route::Unknown
}
