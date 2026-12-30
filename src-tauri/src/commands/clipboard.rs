use arboard;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use clipboard_rs::{common::RustImage, Clipboard, ClipboardContext};
use image;
use std::path::Path;
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;

const PNG_DATA_URL_PREFIX: &str = "data:image/png;base64,";
const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

fn decode_png_data_url(image_data_url: &str) -> Result<Vec<u8>, String> {
    let base64_data = image_data_url
        .strip_prefix(PNG_DATA_URL_PREFIX)
        .ok_or_else(|| "Invalid image data URL".to_string())?;
    let png_bytes = STANDARD
        .decode(base64_data)
        .map_err(|e| format!("Failed to decode base64: {}", e))?;
    if !png_bytes.starts_with(PNG_MAGIC) {
        return Err("Image payload is not a valid PNG".to_string());
    }
    Ok(png_bytes)
}

fn sanitize_png_filename(name: Option<&str>) -> String {
    let candidate = name
        .and_then(|raw| Path::new(raw).file_name())
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|n| !n.is_empty() && !n.contains('\0') && *n != "." && *n != "..");
    match candidate {
        Some(valid) if valid.to_ascii_lowercase().ends_with(".png") => valid.to_string(),
        Some(valid) => format!("{valid}.png"),
        None => "voicetypr-stats.png".to_string(),
    }
}

#[tauri::command]
pub async fn copy_image_to_clipboard(image_data_url: String) -> Result<(), String> {
    let png_bytes = decode_png_data_url(&image_data_url)?;

    // Move to blocking task since clipboard operations are synchronous
    tokio::task::spawn_blocking(move || {
        // Try clipboard-rs first (preserves PNG format, better cross-platform support)
        match try_clipboard_rs(&png_bytes) {
            Ok(()) => {
                log::info!("Successfully copied PNG image using clipboard-rs");
                return Ok(());
            }
            Err(e) => {
                log::warn!("clipboard-rs failed: {}, trying arboard fallback", e);
            }
        }

        // Fallback to arboard if clipboard-rs fails
        try_arboard(&png_bytes)
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))?
}

fn try_clipboard_rs(png_bytes: &[u8]) -> Result<(), String> {
    // Create clipboard context
    let ctx = ClipboardContext::new()
        .map_err(|e| format!("Failed to create clipboard context: {:?}", e))?;

    // Create RustImage directly from PNG bytes
    // RustImage handles the image decoding internally
    let rust_image = RustImage::from_bytes(png_bytes)
        .map_err(|e| format!("Failed to create RustImage from PNG bytes: {:?}", e))?;

    // Set the image to clipboard
    ctx.set_image(rust_image)
        .map_err(|e| format!("Failed to set image to clipboard: {:?}", e))?;

    Ok(())
}

fn try_arboard(png_bytes: &[u8]) -> Result<(), String> {
    // Load image from PNG bytes
    let img =
        image::load_from_memory(png_bytes).map_err(|e| format!("Failed to load image: {}", e))?;

    let rgba_image = img.to_rgba8();
    let (width, height) = (rgba_image.width() as usize, rgba_image.height() as usize);
    let raw_bytes = rgba_image.into_raw();

    // Initialize arboard clipboard
    let mut clipboard = arboard::Clipboard::new()
        .map_err(|e| format!("Failed to initialize arboard clipboard: {}", e))?;

    let image_data = arboard::ImageData {
        width,
        height,
        bytes: raw_bytes.into(),
    };

    // Platform-specific handling for Linux
    #[cfg(target_os = "linux")]
    {
        use arboard::SetExtLinux;
        clipboard
            .set_image(image_data)
            .wait() // On Linux, wait to ensure clipboard persists
            .map_err(|e| format!("Failed to set image with arboard: {}", e))?;
    }

    #[cfg(not(target_os = "linux"))]
    {
        clipboard
            .set_image(image_data)
            .map_err(|e| format!("Failed to set image with arboard: {}", e))?;
    }

    log::info!("Successfully copied image using arboard fallback (RGBA format)");
    Ok(())
}

/// Shows the native Save dialog in Rust and writes only validated PNG bytes to
/// the user-selected destination. Returns `Ok(false)` when the user cancels.
#[tauri::command]
pub async fn save_image_to_file(
    app: AppHandle,
    image_data_url: String,
    default_file_name: Option<String>,
) -> Result<bool, String> {
    let image_bytes = decode_png_data_url(&image_data_url)?;
    let file_name = sanitize_png_filename(default_file_name.as_deref());

    tauri::async_runtime::spawn_blocking(move || {
        let Some(chosen) = app
            .dialog()
            .file()
            .add_filter("Image", &["png"])
            .set_file_name(&file_name)
            .blocking_save_file()
        else {
            return Ok(false);
        };
        let path = chosen
            .into_path()
            .map_err(|_| "The selected image could not be saved.".to_string())?;
        std::fs::write(&path, &image_bytes).map_err(|e| format!("Failed to write file: {}", e))?;
        log::info!("Successfully saved image");
        Ok(true)
    })
    .await
    .map_err(|_| "The save dialog could not be opened.".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_png_data_url_accepts_valid_png_and_rejects_non_png() {
        let valid_png = [PNG_MAGIC.as_slice(), b"rest-of-png"].concat();
        let data_url = format!("{PNG_DATA_URL_PREFIX}{}", STANDARD.encode(&valid_png));
        assert_eq!(decode_png_data_url(&data_url).unwrap(), valid_png);

        // Non-PNG payload must be rejected even with a PNG data URL prefix.
        let fake_png = format!("{PNG_DATA_URL_PREFIX}{}", STANDARD.encode(b"not a png"));
        assert!(decode_png_data_url(&fake_png).is_err());

        // Missing prefix must be rejected.
        assert!(decode_png_data_url("data:image/jpeg;base64,AAAA").is_err());

        // Repeated prefix inside payload must not be stripped by `.replace(...)`.
        let embedded = format!(
            "{PNG_DATA_URL_PREFIX}{}{PNG_DATA_URL_PREFIX}",
            STANDARD.encode(&valid_png)
        );
        assert!(decode_png_data_url(&embedded).is_err());
    }

    #[test]
    fn sanitize_png_filename_strips_directory_components() {
        assert_eq!(sanitize_png_filename(Some("../../evil.png")), "evil.png");
        assert_eq!(sanitize_png_filename(Some("stats")), "stats.png");
        assert_eq!(sanitize_png_filename(None), "voicetypr-stats.png");
    }
}
