//! Shell icon extraction for one local executable, as a PNG data URL.
use super::local_icon_file;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::SIZE,
        Graphics::Gdi::*,
        Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES,
        System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
};

const SIZE_PX: u32 = 64;
/// Largest bitmap accepted from the shell; real jumbo icons are 256 px.
const MAX_SIZE_PX: i32 = 1024;

/// COM for this worker thread. A thread already in another apartment keeps it.
struct Com(bool);

impl Com {
    fn enter() -> Self {
        // SAFETY: balanced by CoUninitialize only when this call succeeded.
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: paired with the successful CoInitializeEx on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

struct OwnedBitmap(HBITMAP);

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        // SAFETY: the bitmap is owned by this value and selected nowhere.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.0 .0));
        }
    }
}

pub(crate) fn windows_icon(path: &str) -> Option<String> {
    local_icon_file(path)?;
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    // Declared first so it outlives every COM object below.
    let _com = Com::enter();
    shell_item_icon(&wide)
        .or_else(|| file_info_icon(&wide))
        .and_then(png_data_url)
}

/// The icon Explorer shows, which also covers packaged (Store) apps.
fn shell_item_icon(path: &[u16]) -> Option<image::RgbaImage> {
    // SAFETY: `path` is NUL-terminated; the bitmap returned by GetImage is
    // owned here and released by `OwnedBitmap`; the DC is deleted before return.
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None).ok()?;
        let side = SIZE_PX as i32;
        let bitmap = OwnedBitmap(
            factory
                .GetImage(
                    SIZE { cx: side, cy: side },
                    SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK,
                )
                .ok()?,
        );
        let mut shape = BITMAP::default();
        if GetObjectW(
            HGDIOBJ(bitmap.0 .0),
            std::mem::size_of::<BITMAP>() as i32,
            Some((&mut shape as *mut BITMAP).cast()),
        ) == 0
        {
            return None;
        }
        let (width, height) = (shape.bmWidth, shape.bmHeight.abs());
        if !(1..=MAX_SIZE_PX).contains(&width) || !(1..=MAX_SIZE_PX).contains(&height) {
            return None;
        }
        let dc = CreateCompatibleDC(None);
        if dc.0.is_null() {
            return None;
        }
        let mut bmi = top_down_bgra(width, height);
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        let lines = GetDIBits(
            dc,
            bitmap.0,
            0,
            height as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(dc);
        // No alpha at all means a legacy bitmap; the older path reads its mask.
        if lines != height || pixels.chunks_exact(4).all(|p| p[3] == 0) {
            return None;
        }
        straight_rgba(&mut pixels);
        let image = image::RgbaImage::from_raw(width as u32, height as u32, pixels)?;
        Some(if image.dimensions() == (SIZE_PX, SIZE_PX) {
            image
        } else {
            image::imageops::resize(
                &image,
                SIZE_PX,
                SIZE_PX,
                image::imageops::FilterType::Lanczos3,
            )
        })
    }
}

fn top_down_bgra(width: i32, height: i32) -> BITMAPINFO {
    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = width;
    bmi.bmiHeader.biHeight = -height;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi
}

/// DIBs are BGRA; modern Shell icons carry premultiplied alpha.
fn straight_rgba(pixels: &mut [u8]) {
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        if pixel[3] > 0 && pixel[3] < 255 {
            for channel in 0..3 {
                pixel[channel] = (pixel[channel] as u32 * 255 / pixel[3] as u32).min(255) as u8;
            }
        }
    }
}

fn png_data_url(image: image::RgbaImage) -> Option<String> {
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(format!(
        "data:image/png;base64,{}",
        STANDARD.encode(png.into_inner())
    ))
}

/// Fallback for files the shell item API cannot render.
fn file_info_icon(path: &[u16]) -> Option<image::RgbaImage> {
    // All handles are released even when extraction/rendering fails.
    unsafe {
        let mut info = SHFILEINFOW::default();
        if SHGetFileInfoW(
            PCWSTR(path.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        ) == 0
        {
            return None;
        }
        let result = (|| {
            let dc = CreateCompatibleDC(None);
            if dc.0.is_null() {
                return None;
            }
            let bmi = top_down_bgra(SIZE_PX as i32, SIZE_PX as i32);
            let mut bits = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            {
                Ok(bitmap) => bitmap,
                Err(_) => {
                    let _ = DeleteDC(dc);
                    return None;
                }
            };
            let previous = SelectObject(dc, HGDIOBJ(bitmap.0));
            let len = (SIZE_PX * SIZE_PX * 4) as usize;
            let side = SIZE_PX as i32;
            std::ptr::write_bytes(bits, 0, len);
            let drawn = DrawIconEx(dc, 0, 0, info.hIcon, side, side, 0, None, DI_NORMAL).is_ok();
            let mut pixels = std::slice::from_raw_parts(bits.cast::<u8>(), len).to_vec();
            let has_alpha = pixels.chunks_exact(4).any(|p| p[3] != 0);
            // Older icons carry only an AND mask. Preserve their transparency.
            let mask_ok =
                has_alpha || DrawIconEx(dc, 0, 0, info.hIcon, side, side, 0, None, DI_MASK).is_ok();
            if !has_alpha && mask_ok {
                let mask = std::slice::from_raw_parts(bits.cast::<u8>(), len);
                for (pixel, mask_pixel) in pixels.chunks_exact_mut(4).zip(mask.chunks_exact(4)) {
                    pixel[3] = 255 - mask_pixel[0];
                }
            }
            SelectObject(dc, previous);
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(dc);
            if !drawn || !mask_ok {
                return None;
            }
            straight_rgba(&mut pixels);
            image::RgbaImage::from_raw(SIZE_PX, SIZE_PX, pixels)
        })();
        let _ = DestroyIcon(info.hIcon);
        result
    }
}
