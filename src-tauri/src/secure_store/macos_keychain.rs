//! Direct macOS Keychain (`Security.framework` + `CoreFoundation.framework`)
//! persistence for the random 256-bit v2 master key.
//!
//! Uses the standard macOS file-based login keychain rather than the Data
//! Protection Keychain because Voicetypr is a non-sandboxed Developer ID app
//! (`app-sandbox = false`, no provisioning profile or `keychain-access-groups`),
//! where `kSecUseDataProtectionKeychain` fails with `errSecMissingEntitlement`.
//!
//! Uses RAII `CfGuard` wrappers for every owned `CFTypeRef` (Create Rule and
//! `CF_RETURNS_RETAINED` outputs) to guarantee zero CoreFoundation leaks.

use super::zeroize::ZeroizingKey;
use std::ffi::c_void;
use std::marker::{PhantomData, PhantomPinned};
use std::ptr;

type CFTypeRef = *const c_void;
type CFAllocatorRef = *const c_void;
type CFStringRef = *const c_void;
type CFDataRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFIndex = isize;
type CFTypeID = usize;
type CFStringEncoding = u32;
type OSStatus = i32;
type Boolean = u8;

const K_CF_STRING_ENCODING_UTF8: CFStringEncoding = 0x0800_0100;
const ERR_SEC_SUCCESS: OSStatus = 0;
const ERR_SEC_DUPLICATE_ITEM: OSStatus = -25299;
const ERR_SEC_ITEM_NOT_FOUND: OSStatus = -25300;

const SERVICE: &str = "com.ideaplexa.voicetypr.secure-store";
const ACCOUNT: &str = "master-key-v2";

#[repr(C)]
struct CFDictionaryKeyCallBacks {
    _data: [u8; 0],
    _marker: PhantomData<(*mut u8, PhantomPinned)>,
}

#[repr(C)]
struct CFDictionaryValueCallBacks {
    _data: [u8; 0],
    _marker: PhantomData<(*mut u8, PhantomPinned)>,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: CFTypeRef;
    static kCFTypeDictionaryKeyCallBacks: CFDictionaryKeyCallBacks;
    static kCFTypeDictionaryValueCallBacks: CFDictionaryValueCallBacks;

    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    fn CFStringCreateWithBytes(
        alloc: CFAllocatorRef,
        bytes: *const u8,
        num_bytes: CFIndex,
        encoding: CFStringEncoding,
        is_external_representation: Boolean,
    ) -> CFStringRef;
    fn CFDataCreate(allocator: CFAllocatorRef, bytes: *const u8, length: CFIndex) -> CFDataRef;
    fn CFDataGetTypeID() -> CFTypeID;
    fn CFDataGetLength(the_data: CFDataRef) -> CFIndex;
    fn CFDataGetBytePtr(the_data: CFDataRef) -> *const u8;
    fn CFDictionaryCreate(
        allocator: CFAllocatorRef,
        keys: *const *const c_void,
        values: *const *const c_void,
        num_values: CFIndex,
        key_call_backs: *const CFDictionaryKeyCallBacks,
        value_call_backs: *const CFDictionaryValueCallBacks,
    ) -> CFDictionaryRef;
}

#[link(name = "Security", kind = "framework")]
extern "C" {
    static kSecClass: CFStringRef;
    static kSecClassGenericPassword: CFStringRef;
    static kSecAttrService: CFStringRef;
    static kSecAttrAccount: CFStringRef;
    static kSecValueData: CFStringRef;
    static kSecReturnData: CFStringRef;
    static kSecMatchLimit: CFStringRef;
    static kSecMatchLimitOne: CFStringRef;

    fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecItemAdd(attributes: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
}

/// RAII guard for owned CoreFoundation objects (Create Rule / CF_RETURNS_RETAINED).
struct CfGuard(CFTypeRef);

impl CfGuard {
    fn new(ptr: CFTypeRef) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    fn as_ptr(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for CfGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an owned non-null CFTypeRef.
            unsafe {
                CFRelease(self.0);
            }
        }
    }
}

fn cf_string(s: &str) -> Result<CfGuard, String> {
    let len = CFIndex::try_from(s.len()).map_err(|_| "CFString length overflow")?;
    // SAFETY: `s.as_ptr()` is valid for `len` UTF-8 bytes.
    let ptr = unsafe {
        CFStringCreateWithBytes(ptr::null(), s.as_ptr(), len, K_CF_STRING_ENCODING_UTF8, 0)
    };
    CfGuard::new(ptr).ok_or_else(|| "Failed to allocate CFString".to_string())
}

fn cf_data(bytes: &[u8]) -> Result<CfGuard, String> {
    let len = CFIndex::try_from(bytes.len()).map_err(|_| "CFData length overflow")?;
    // SAFETY: `bytes.as_ptr()` is valid for `len` bytes.
    let ptr = unsafe { CFDataCreate(ptr::null(), bytes.as_ptr(), len) };
    CfGuard::new(ptr).ok_or_else(|| "Failed to allocate CFData".to_string())
}

fn cf_dict(keys: &[CFTypeRef], values: &[CFTypeRef]) -> Result<CfGuard, String> {
    debug_assert_eq!(keys.len(), values.len());
    let len = CFIndex::try_from(keys.len()).map_err(|_| "CFDictionary length overflow")?;
    // SAFETY: `keys` and `values` are parallel arrays of valid CFTypeRefs of length `len`;
    // standard CFType callbacks retain/release keys and values on dictionary lifecycle.
    let ptr = unsafe {
        CFDictionaryCreate(
            ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            len,
            ptr::addr_of!(kCFTypeDictionaryKeyCallBacks),
            ptr::addr_of!(kCFTypeDictionaryValueCallBacks),
        )
    };
    CfGuard::new(ptr).ok_or_else(|| "Failed to allocate CFDictionary".to_string())
}

enum KeychainError {
    NotFound,
    DuplicateItem,
    Corrupted(&'static str),
    Unavailable(OSStatus),
    Allocation(String),
}

fn read_existing_key() -> Result<ZeroizingKey, KeychainError> {
    let service = cf_string(SERVICE).map_err(KeychainError::Allocation)?;
    let account = cf_string(ACCOUNT).map_err(KeychainError::Allocation)?;
    // SAFETY: Reading immutable Apple framework CFStringRef/CFBooleanRef constants.
    let (keys, values) = unsafe {
        (
            [
                kSecClass,
                kSecAttrService,
                kSecAttrAccount,
                kSecReturnData,
                kSecMatchLimit,
            ],
            [
                kSecClassGenericPassword,
                service.as_ptr(),
                account.as_ptr(),
                kCFBooleanTrue,
                kSecMatchLimitOne,
            ],
        )
    };
    let query = cf_dict(&keys, &values).map_err(KeychainError::Allocation)?;

    let mut result: CFTypeRef = ptr::null();
    // SAFETY: `query` is a valid CFDictionaryRef and `result` is a valid out-pointer.
    let status = unsafe { SecItemCopyMatching(query.as_ptr(), &mut result) };
    let result_guard = CfGuard::new(result);

    if status == ERR_SEC_ITEM_NOT_FOUND {
        return Err(KeychainError::NotFound);
    }
    if status != ERR_SEC_SUCCESS {
        return Err(KeychainError::Unavailable(status));
    }

    let data_guard = result_guard.ok_or(KeychainError::Corrupted(
        "Keychain returned empty master key reference",
    ))?;

    // SAFETY: `data_guard.as_ptr()` is a non-null owned CFTypeRef.
    let is_cf_data = unsafe { CFGetTypeID(data_guard.as_ptr()) == CFDataGetTypeID() };
    if !is_cf_data {
        return Err(KeychainError::Corrupted(
            "Keychain master key item has unexpected type",
        ));
    }

    // SAFETY: Type ID verified as CFDataRef above.
    let len = unsafe { CFDataGetLength(data_guard.as_ptr()) };
    if len != 32 {
        return Err(KeychainError::Corrupted(
            "Keychain master key item has unexpected length",
        ));
    }

    // SAFETY: `len == 32` and `CFDataGetBytePtr` returns a pointer valid for `len` bytes
    // for the lifetime of `data_guard`.
    let data_ptr = unsafe { CFDataGetBytePtr(data_guard.as_ptr()) };
    if data_ptr.is_null() {
        return Err(KeychainError::Corrupted(
            "Keychain master key data pointer is null",
        ));
    }

    let mut key = ZeroizingKey::zeroed();
    // SAFETY: `data_ptr` is non-null and valid for 32 bytes.
    unsafe {
        ptr::copy_nonoverlapping(data_ptr, key.as_mut_bytes().as_mut_ptr(), 32);
    }
    Ok(key)
}

fn store_new_key(key: &ZeroizingKey) -> Result<(), KeychainError> {
    let service = cf_string(SERVICE).map_err(KeychainError::Allocation)?;
    let account = cf_string(ACCOUNT).map_err(KeychainError::Allocation)?;
    let value_data = cf_data(key.as_bytes()).map_err(KeychainError::Allocation)?;
    // SAFETY: Reading immutable Apple framework CFStringRef constants.
    // Stored in the standard login keychain (non-sandboxed Developer ID app);
    // `kSecAttrAccessible*` is ignored by the file-based login keychain.
    let (keys, values) = unsafe {
        (
            [kSecClass, kSecAttrService, kSecAttrAccount, kSecValueData],
            [
                kSecClassGenericPassword,
                service.as_ptr(),
                account.as_ptr(),
                value_data.as_ptr(),
            ],
        )
    };
    let attrs = cf_dict(&keys, &values).map_err(KeychainError::Allocation)?;

    // SAFETY: `attrs` is a valid CFDictionaryRef and a null result out-pointer is allowed.
    let status = unsafe { SecItemAdd(attrs.as_ptr(), ptr::null_mut()) };
    match status {
        ERR_SEC_SUCCESS => Ok(()),
        ERR_SEC_DUPLICATE_ITEM => Err(KeychainError::DuplicateItem),
        other => Err(KeychainError::Unavailable(other)),
    }
}

pub(super) fn load_existing_only() -> Result<Option<ZeroizingKey>, String> {
    match read_existing_key() {
        Ok(key) => Ok(Some(key)),
        Err(KeychainError::NotFound) => Ok(None),
        Err(KeychainError::Corrupted(msg)) => {
            log::error!("Secure store Keychain master key error: {}", msg);
            Err(msg.to_string())
        }
        Err(KeychainError::Unavailable(status)) => {
            log::warn!(
                "macOS Keychain unavailable while reading master key (OSStatus={}); falling back without modifying saved secrets",
                status
            );
            Ok(None)
        }
        Err(KeychainError::Allocation(msg)) => {
            log::warn!("macOS Keychain allocation error: {}", msg);
            Ok(None)
        }
        Err(KeychainError::DuplicateItem) => Ok(None),
    }
}

pub(super) fn load_or_create_key() -> Result<Option<ZeroizingKey>, String> {
    match read_existing_key() {
        Ok(key) => Ok(Some(key)),
        Err(KeychainError::NotFound) => {
            let key = ZeroizingKey::generate_random();
            match store_new_key(&key) {
                Ok(()) => Ok(Some(key)),
                Err(KeychainError::DuplicateItem) => {
                    // Concurrent launch created the Keychain item first; re-read it.
                    match read_existing_key() {
                        Ok(existing) => Ok(Some(existing)),
                        Err(KeychainError::Corrupted(msg)) => {
                            log::error!("Secure store Keychain master key error: {}", msg);
                            Err(msg.to_string())
                        }
                        Err(KeychainError::Unavailable(status)) => {
                            log::warn!(
                                "macOS Keychain unavailable after duplicate-item race (OSStatus={}); falling back without modifying saved secrets",
                                status
                            );
                            Ok(None)
                        }
                        Err(KeychainError::NotFound) => {
                            log::warn!(
                                "macOS Keychain item missing after duplicate-item race; falling back without modifying saved secrets"
                            );
                            Ok(None)
                        }
                        Err(KeychainError::Allocation(msg)) => {
                            log::warn!("macOS Keychain allocation error: {}", msg);
                            Ok(None)
                        }
                        Err(KeychainError::DuplicateItem) => Ok(None),
                    }
                }
                Err(KeychainError::Unavailable(status)) => {
                    log::warn!(
                        "macOS Keychain unavailable while storing master key (OSStatus={}); falling back without modifying saved secrets",
                        status
                    );
                    Ok(None)
                }
                Err(KeychainError::Allocation(msg)) => {
                    log::warn!("macOS Keychain allocation error: {}", msg);
                    Ok(None)
                }
                Err(KeychainError::Corrupted(msg)) => Err(msg.to_string()),
                Err(KeychainError::NotFound) => Ok(None),
            }
        }
        Err(KeychainError::Corrupted(msg)) => {
            log::error!("Secure store Keychain master key error: {}", msg);
            Err(msg.to_string())
        }
        Err(KeychainError::Unavailable(status)) => {
            log::warn!(
                "macOS Keychain unavailable while reading master key (OSStatus={}); falling back without modifying saved secrets",
                status
            );
            Ok(None)
        }
        Err(KeychainError::Allocation(msg)) => {
            log::warn!("macOS Keychain allocation error: {}", msg);
            Ok(None)
        }
        Err(KeychainError::DuplicateItem) => Ok(None),
    }
}
