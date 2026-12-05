//! Keeps the main window inside the screen's work area, so its bottom row
//! (Back, Skip for now, Continue) never sits under the Windows taskbar on a
//! small or highly scaled display.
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

/// The content size, minimum content size and frame origin to apply.
#[derive(Debug, PartialEq)]
struct Fit {
    inner: (f64, f64),
    minimum: (f64, f64),
    origin: (f64, f64),
}

/// What to apply so a window whose frame is `outer` (with `chrome` between
/// its frame and its content) lies inside `work`: the content size, the new
/// minimum content size and the frame's origin. A window shrunk below the
/// design size on a small screen grows back toward it where this work area
/// allows, which also restores the design minimum. `None` when it already
/// fits at the size it should have.
fn fitted(work: Rect, outer: Rect, chrome: (f64, f64)) -> Option<Fit> {
    let inside = outer.x >= work.x
        && outer.y >= work.y
        && outer.x + outer.width <= work.x + work.width
        && outer.y + outer.height <= work.y + work.height;
    let width = outer.width.max(DESIGN.0 + chrome.0).min(work.width);
    let height = outer.height.max(DESIGN.1 + chrome.1).min(work.height);
    if inside && width == outer.width && height == outer.height {
        return None;
    }
    let inner = ((width - chrome.0).floor(), (height - chrome.1).floor());
    let minimum = (DESIGN.0.min(inner.0), DESIGN.1.min(inner.1));
    let clamp = |at: f64, size: f64, start: f64, span: f64| at.max(start).min(start + span - size);
    let origin = (
        clamp(outer.x, width, work.x, work.width),
        clamp(outer.y, height, work.y, work.height),
    );
    Some(Fit {
        inner,
        minimum,
        origin,
    })
}

/// Shrinks and moves a normal (not maximised or full-screen) main window so it
/// lies inside the work area of the display it is on.
pub fn fit_to_work_area(window: &WebviewWindow) {
    if window.is_maximized().unwrap_or(false) || window.is_fullscreen().unwrap_or(false) {
        return;
    }
    let measured = crate::utils::monitor::catch_monitor_panic(|| {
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
    })
    .flatten();
    let Some((work, outer, chrome)) = measured else {
        return;
    };
    let Some(Fit {
        inner,
        minimum,
        origin,
    }) = fitted(work, outer, chrome)
    else {
        return;
    };
    let applied = window
        .set_min_size(Some(LogicalSize::new(minimum.0, minimum.1)))
        .is_ok()
        && window.set_size(LogicalSize::new(inner.0, inner.1)).is_ok()
        && window
            .set_position(LogicalPosition::new(origin.0, origin.1))
            .is_ok();
    if applied {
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
        let Fit {
            inner,
            minimum,
            origin,
        } = fitted(work(1280.0, 672.0), centred, CHROME).unwrap();
        assert_eq!(inner.0, 1000.0);
        assert!(
            origin.1 >= 0.0 && origin.1 + inner.1 + CHROME.1 <= 672.0,
            "the bottom row would sit under the taskbar"
        );
        assert_eq!(minimum, inner);
    }

    #[test]
    fn a_shrunk_window_grows_back_to_the_design_size_on_a_larger_screen() {
        let laptop = Rect {
            x: 134.0,
            y: 4.0,
            ..DESIGNED
        };
        let small = fitted(work(1280.0, 672.0), laptop, CHROME).unwrap();
        let shrunk = Rect {
            x: 200.0,
            y: 100.0,
            width: small.inner.0 + CHROME.0,
            height: small.inner.1 + CHROME.1,
        };
        let Fit {
            inner,
            minimum,
            origin,
        } = fitted(work(1920.0, 1032.0), shrunk, CHROME)
            .expect("a shrunk window grows back on a larger screen");
        assert_eq!(inner, DESIGN);
        assert_eq!(minimum, DESIGN);
        assert_eq!(origin, (200.0, 100.0));
        let grown = Rect {
            x: 200.0,
            y: 100.0,
            ..DESIGNED
        };
        assert_eq!(fitted(work(1920.0, 1032.0), grown, CHROME), None);
    }

    #[test]
    fn a_shrunk_window_grows_only_as_far_as_the_screen_allows() {
        let shrunk = Rect {
            x: 0.0,
            y: 0.0,
            width: 1010.7,
            height: 600.0,
        };
        let Fit { inner, minimum, .. } = fitted(work(1920.0, 650.0), shrunk, CHROME).unwrap();
        assert_eq!(inner, (1000.0, (650.0 - CHROME.1).floor()));
        assert_eq!(minimum, inner);
    }

    #[test]
    fn a_window_dragged_past_the_edge_moves_back_without_shrinking() {
        let low = Rect {
            x: 200.0,
            y: 500.0,
            ..DESIGNED
        };
        let Fit { inner, origin, .. } = fitted(work(1920.0, 1032.0), low, CHROME).unwrap();
        assert_eq!(inner, (1000.0, 680.0));
        assert_eq!(origin, (200.0, 1032.0 - 711.3));
    }
}
