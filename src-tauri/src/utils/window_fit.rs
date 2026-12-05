//! Keeps the main window inside the screen's work area, so its bottom row
//! (Back, Skip for now, Continue) never sits under the Windows taskbar on a
//! small or highly scaled display.
#[cfg(target_os = "macos")]
use tauri::Manager;
use tauri::{LogicalPosition, LogicalSize, WebviewWindow};

/// The design size of the main window, matching `tauri.conf.json`.
const DESIGN: (f64, f64) = (1000.0, 680.0);

/// A rectangle in logical pixels: origin and size.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// A new content size and the minimum that goes with it.
#[derive(Debug, PartialEq)]
struct Resize {
    inner: (f64, f64),
    minimum: (f64, f64),
}

/// What to apply: a resize when the frame does not fit, and a new frame
/// origin when it must move. A move alone leaves the size and minimum as
/// they are.
#[derive(Debug, PartialEq)]
struct Fit {
    size: Option<Resize>,
    origin: Option<(f64, f64)>,
}

/// What to apply so a window whose frame is `outer` (with `chrome` between
/// its frame and its content) lies inside `work`. `None` when it already
/// fits, or when the work area is too small to hold any content (a monitor
/// mid-change can report one), so a bad reading never shrinks the window.
fn fitted(work: Rect, outer: Rect, chrome: (f64, f64)) -> Option<Fit> {
    let usable = [work.x, work.y, work.width, work.height, chrome.0, chrome.1]
        .iter()
        .all(|value| value.is_finite())
        && work.width - chrome.0 >= 1.0
        && work.height - chrome.1 >= 1.0;
    if !usable {
        return None;
    }
    let inside = outer.x >= work.x
        && outer.y >= work.y
        && outer.x + outer.width <= work.x + work.width
        && outer.y + outer.height <= work.y + work.height;
    if inside {
        return None;
    }
    let width = outer.width.min(work.width);
    let height = outer.height.min(work.height);
    let inner = ((width - chrome.0).floor(), (height - chrome.1).floor());
    let clamp = |at: f64, size: f64, start: f64, span: f64| at.max(start).min(start + span - size);
    let origin = (
        clamp(outer.x, width, work.x, work.width),
        clamp(outer.y, height, work.y, work.height),
    );
    Some(Fit {
        size: (width != outer.width || height != outer.height).then_some(Resize {
            inner,
            minimum: (DESIGN.0.min(inner.0), DESIGN.1.min(inner.1)),
        }),
        origin: (origin != (outer.x, outer.y)).then_some(origin),
    })
}

/// The work area, the window frame and the chrome between frame and content,
/// in logical pixels; `None` for a maximised or full-screen window or when the
/// monitor can't be read.
fn measure(window: &WebviewWindow) -> Option<(Rect, Rect, (f64, f64))> {
    if window.is_maximized().unwrap_or(false) || window.is_fullscreen().unwrap_or(false) {
        return None;
    }
    let monitor = window.current_monitor().ok().flatten()?;
    let scale = monitor.scale_factor();
    let work = monitor.work_area();
    let position = window.outer_position().ok()?;
    let outer = window.outer_size().ok()?;
    let inner = window.inner_size().ok()?;
    let logical = |value: f64| value / scale;
    Some((
        Rect {
            x: logical(work.position.x as f64),
            y: logical(work.position.y as f64),
            width: logical(work.size.width as f64),
            height: logical(work.size.height as f64),
        },
        Rect {
            x: logical(position.x as f64),
            y: logical(position.y as f64),
            width: logical(outer.width as f64),
            height: logical(outer.height as f64),
        },
        (
            logical(outer.width.saturating_sub(inner.width) as f64),
            logical(outer.height.saturating_sub(inner.height) as f64),
        ),
    ))
}

/// Shrinks and moves a normal (not maximised or full-screen) main window so it
/// lies inside the work area of the display it is on. On macOS the monitor
/// lookup runs on the main thread, where AppKit requires it; callers may be on
/// a worker (an async command).
pub fn fit_to_work_area(window: &WebviewWindow) {
    #[cfg(target_os = "macos")]
    let measured = {
        let main_window = window.clone();
        crate::utils::monitor::on_main(window.app_handle(), move || measure(&main_window))
    };
    #[cfg(not(target_os = "macos"))]
    let measured = crate::utils::monitor::catch_monitor_panic(|| measure(window)).flatten();
    let Some((work, outer, chrome)) = measured else {
        return;
    };
    let Some(Fit { size, origin }) = fitted(work, outer, chrome) else {
        return;
    };
    // The minimum changes only together with a resize: a window that only
    // moves keeps its size and minimum.
    let resized = size.is_none_or(|Resize { inner, minimum }| {
        window
            .set_min_size(Some(LogicalSize::new(minimum.0, minimum.1)))
            .is_ok()
            && window.set_size(LogicalSize::new(inner.0, inner.1)).is_ok()
    });
    let moved = origin.is_none_or(|(x, y)| window.set_position(LogicalPosition::new(x, y)).is_ok());
    if resized && moved {
        log::info!("Main window moved inside the work area");
    } else {
        log::warn!("Could not move the main window inside the work area");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESIGNED: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 1010.7,
        height: 711.3,
    };
    const CHROME: (f64, f64) = (10.7, 31.3);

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
            x: 460.0,
            y: 160.0,
            ..DESIGNED
        };
        assert_eq!(fitted(work(1920.0, 1032.0), centred, CHROME), None);
    }

    #[test]
    fn the_bottom_row_clears_the_taskbar_on_a_150_percent_laptop() {
        // 1920x1080 at 150% with a 48px taskbar: a 1280x672 work area, and the
        // window centred on the whole screen overlaps the taskbar.
        let centred = Rect {
            x: 134.0,
            y: 4.0,
            ..DESIGNED
        };
        let fit = fitted(work(1280.0, 672.0), centred, CHROME).unwrap();
        let Resize { inner, minimum } = fit.size.expect("the window must shrink");
        let (_, y) = fit.origin.expect("the window must move up");
        assert_eq!(inner.0, 1000.0);
        assert!(
            y >= 0.0 && y + inner.1 + CHROME.1 <= 672.0,
            "the bottom row would sit under the taskbar"
        );
        assert_eq!(minimum, inner);
    }

    #[test]
    fn a_window_dragged_past_the_edge_moves_back_without_shrinking() {
        let low = Rect {
            x: 200.0,
            y: 500.0,
            ..DESIGNED
        };
        let fit = fitted(work(1920.0, 1032.0), low, CHROME).unwrap();
        assert_eq!(fit.size, None, "a move alone keeps the size and minimum");
        assert_eq!(fit.origin, Some((200.0, 1032.0 - 711.3)));
    }

    #[test]
    fn an_unusable_work_area_changes_nothing() {
        let low = Rect {
            x: 200.0,
            y: 500.0,
            ..DESIGNED
        };
        assert_eq!(fitted(work(0.0, 0.0), low, CHROME), None);
        assert_eq!(fitted(work(8.0, 20.0), low, CHROME), None);
        assert_eq!(fitted(work(f64::NAN, 1032.0), low, CHROME), None);
        // Less than one pixel of content would round to a zero size and minimum.
        assert_eq!(fitted(work(1920.0, CHROME.1 + 0.2), low, CHROME), None);
    }
}
