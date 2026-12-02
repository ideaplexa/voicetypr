//! Keeps the main window inside the screen's work area, so its bottom row
//! (Back, Skip for now, Continue) never sits under the Windows taskbar on a
//! small or highly scaled display.
use tauri::{LogicalPosition, LogicalSize, WebviewWindow};

/// The design size of the main window, matching `tauri.conf.json`.
const DESIGN: (f64, f64) = (1000.0, 680.0);

/// The inner size that fits `work` once the window's frame (`chrome`) is
/// added, or `None` when the design size already fits. Logical pixels.
fn fitted_inner_size(chrome: (f64, f64), work: (f64, f64)) -> Option<(f64, f64)> {
    let fits = |design: f64, chrome: f64, work: f64| design + chrome <= work;
    if fits(DESIGN.0, chrome.0, work.0) && fits(DESIGN.1, chrome.1, work.1) {
        return None;
    }
    Some((
        DESIGN.0.min(work.0 - chrome.0).floor(),
        DESIGN.1.min(work.1 - chrome.1).floor(),
    ))
}

/// Shrinks and recentres the main window when its design size would overflow
/// the work area of the display it is on.
pub fn fit_to_work_area(window: &WebviewWindow) {
    let measured = crate::utils::monitor::catch_monitor_panic(|| {
        let monitor = window.current_monitor().ok().flatten()?;
        let scale = monitor.scale_factor();
        let work = monitor.work_area();
        let outer = window.outer_size().ok()?;
        let inner = window.inner_size().ok()?;
        Some((
            scale,
            (
                work.position.x as f64 / scale,
                work.position.y as f64 / scale,
            ),
            (
                work.size.width as f64 / scale,
                work.size.height as f64 / scale,
            ),
            (
                outer.width.saturating_sub(inner.width) as f64 / scale,
                outer.height.saturating_sub(inner.height) as f64 / scale,
            ),
        ))
    })
    .flatten();
    let Some((_, origin, work, chrome)) = measured else {
        return;
    };
    let Some((width, height)) = fitted_inner_size(chrome, work) else {
        return;
    };
    log::info!("Main window shrunk to fit the work area");
    let _ = window.set_min_size(Some(LogicalSize::new(width, height)));
    let _ = window.set_size(LogicalSize::new(width, height));
    let _ = window.set_position(LogicalPosition::new(
        origin.0 + ((work.0 - width - chrome.0) / 2.0).max(0.0),
        origin.1 + ((work.1 - height - chrome.1) / 2.0).max(0.0),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_keeps_its_design_size_when_it_fits() {
        assert_eq!(fitted_inner_size((16.0, 39.0), (1920.0, 1032.0)), None);
        assert_eq!(fitted_inner_size((0.0, 28.0), (1440.0, 875.0)), None);
    }

    #[test]
    fn the_window_fits_above_the_taskbar_on_a_150_percent_laptop() {
        // 1920x1080 at 150% with a 48px taskbar: a 1280x672 work area.
        let (width, height) = fitted_inner_size((10.7, 31.3), (1280.0, 672.0)).unwrap();
        assert_eq!(width, 1000.0);
        assert!(
            height + 31.3 <= 672.0,
            "the bottom row would sit under the taskbar"
        );
    }
}
