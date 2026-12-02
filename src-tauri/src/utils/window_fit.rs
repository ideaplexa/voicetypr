//! Keeps the main window inside the screen's work area, so its bottom row
//! (Back, Skip for now, Continue) never sits under the Windows taskbar on a
//! small or highly scaled display. Windows only: on macOS the monitor lookup
//! is not safe off the main thread and the window manager already keeps
//! windows clear of the Dock.
use tauri::{LogicalSize, PhysicalPosition, PhysicalSize, WebviewWindow};

/// The design content size of the main window in logical pixels, matching
/// `tauri.conf.json`.
const DESIGN: (f64, f64) = (1000.0, 680.0);

/// A rectangle in physical pixels: origin and size.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// What to apply, in physical pixels: a new content size with its minimum
/// when the frame must shrink or may grow back, and a new frame origin when
/// it must move.
#[derive(Debug, PartialEq)]
struct Resize {
    inner: (f64, f64),
    minimum: (f64, f64),
}

#[derive(Debug, PartialEq)]
struct Fit {
    size: Option<Resize>,
    origin: Option<(f64, f64)>,
}

/// How a window whose frame is `outer` (with `chrome` between its frame and
/// its content) comes to lie inside `work`. A window below the design size
/// grows back to it where the work area allows, so a minimum lowered on a
/// small screen returns on a larger one. `None` when the work area is
/// unusable.
fn fitted(work: Rect, outer: Rect, chrome: (f64, f64), design: (f64, f64)) -> Option<Fit> {
    if work.width <= chrome.0 || work.height <= chrome.1 {
        return None;
    }
    let width = outer.width.max(design.0 + chrome.0).min(work.width);
    let height = outer.height.max(design.1 + chrome.1).min(work.height);
    let inner = ((width - chrome.0).floor(), (height - chrome.1).floor());
    let clamp = |at: f64, size: f64, start: f64, span: f64| at.max(start).min(start + span - size);
    let origin = (
        clamp(outer.x, width, work.x, work.width),
        clamp(outer.y, height, work.y, work.height),
    );
    Some(Fit {
        size: (width != outer.width || height != outer.height).then_some(Resize {
            inner,
            minimum: (design.0.min(inner.0), design.1.min(inner.1)),
        }),
        origin: (origin != (outer.x, outer.y)).then_some(origin),
    })
}

/// Shrinks and moves a normal (not maximised or full-screen) main window so it
/// lies inside the work area of the display it is on.
pub fn fit_to_work_area(window: &WebviewWindow) {
    if cfg!(not(target_os = "windows")) {
        return;
    }
    if window.is_maximized().unwrap_or(false) || window.is_fullscreen().unwrap_or(false) {
        return;
    }
    let measured = crate::utils::monitor::catch_monitor_panic(|| {
        let monitor = window.current_monitor().ok().flatten()?;
        let scale = window.scale_factor().ok()?;
        let work = monitor.work_area();
        let position = window.outer_position().ok()?;
        let outer = window.outer_size().ok()?;
        let inner = window.inner_size().ok()?;
        Some((
            Rect {
                x: work.position.x as f64,
                y: work.position.y as f64,
                width: work.size.width as f64,
                height: work.size.height as f64,
            },
            Rect {
                x: position.x as f64,
                y: position.y as f64,
                width: outer.width as f64,
                height: outer.height as f64,
            },
            (
                outer.width.saturating_sub(inner.width) as f64,
                outer.height.saturating_sub(inner.height) as f64,
            ),
            ((DESIGN.0 * scale).round(), (DESIGN.1 * scale).round()),
            scale,
        ))
    })
    .flatten();
    let Some((work, outer, chrome, design, scale)) = measured else {
        return;
    };
    let Some(Fit { size, origin }) = fitted(work, outer, chrome, design) else {
        log::warn!("Skipped fitting the main window: no usable work area");
        return;
    };
    if size.is_none() && origin.is_none() {
        return;
    }
    let resized = size.is_none_or(|Resize { inner, minimum }| {
        window
            .set_min_size(Some(LogicalSize::new(minimum.0 / scale, minimum.1 / scale)))
            .is_ok()
            && window
                .set_size(PhysicalSize::new(inner.0 as u32, inner.1 as u32))
                .is_ok()
    });
    let moved = origin.is_none_or(|(x, y)| {
        window
            .set_position(PhysicalPosition::new(x as i32, y as i32))
            .is_ok()
    });
    if resized && moved {
        log::info!("Main window moved inside the work area");
    } else {
        log::warn!("Could not move the main window inside the work area");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 1920x1080 at 150% with a 72px taskbar: the design content size is
    // 1500x1020 and the frame adds 16x47.
    const DESIGN_150: (f64, f64) = (1500.0, 1020.0);
    const CHROME: (f64, f64) = (16.0, 47.0);
    const FRAME: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 1516.0,
        height: 1067.0,
    };

    fn work(width: f64, height: f64) -> Rect {
        Rect {
            x: 0.0,
            y: 0.0,
            width,
            height,
        }
    }

    #[test]
    fn a_window_inside_the_work_area_is_left_alone() {
        let centred = Rect {
            x: 1162.0,
            y: 300.0,
            ..FRAME
        };
        let fit = fitted(work(3840.0, 2088.0), centred, CHROME, DESIGN_150).unwrap();
        assert_eq!(fit.size, None);
        assert_eq!(fit.origin, None);
    }

    #[test]
    fn the_bottom_row_clears_the_taskbar_on_a_150_percent_laptop() {
        let centred = Rect {
            x: 202.0,
            y: 6.0,
            ..FRAME
        };
        let fit = fitted(work(1920.0, 1008.0), centred, CHROME, DESIGN_150).unwrap();
        let Resize { inner, minimum } = fit.size.expect("the window must shrink");
        let (_, y) = fit.origin.expect("the window must move up");
        assert_eq!(inner.0, 1500.0);
        assert!(
            y >= 0.0 && y + inner.1 + CHROME.1 <= 1008.0,
            "the bottom row would sit under the taskbar"
        );
        assert_eq!(minimum, inner);
    }

    #[test]
    fn a_window_dragged_past_the_edge_moves_back_without_resizing() {
        let low = Rect {
            x: 300.0,
            y: 1500.0,
            ..FRAME
        };
        let fit = fitted(work(3840.0, 2088.0), low, CHROME, DESIGN_150).unwrap();
        assert_eq!(fit.size, None);
        assert_eq!(fit.origin, Some((300.0, 2088.0 - 1067.0)));
    }

    #[test]
    fn a_shrunk_window_grows_back_to_the_design_size_on_a_larger_screen() {
        let small = fitted(work(1920.0, 1008.0), FRAME, CHROME, DESIGN_150).unwrap();
        let shrunk = small.size.unwrap().inner;
        let low = Rect {
            width: shrunk.0 + CHROME.0,
            height: shrunk.1 + CHROME.1,
            ..FRAME
        };
        let large = fitted(work(3840.0, 2088.0), low, CHROME, DESIGN_150).unwrap();
        assert_eq!(
            large.size,
            Some(Resize {
                inner: DESIGN_150,
                minimum: DESIGN_150,
            })
        );
    }

    #[test]
    fn an_unusable_work_area_changes_nothing() {
        assert_eq!(fitted(work(0.0, 0.0), FRAME, CHROME, DESIGN_150), None);
    }
}
