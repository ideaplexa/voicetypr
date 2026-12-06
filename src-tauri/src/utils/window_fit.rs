//! Keeps the main window inside the screen's work area, so its bottom row
//! (Back, Skip for now, Continue) never sits under the Windows taskbar on a
//! small or highly scaled display.
use std::sync::Mutex;

#[cfg(target_os = "macos")]
use tauri::Manager;
use tauri::{LogicalSize, PhysicalPosition, PhysicalSize, WebviewWindow};

/// The design content size of the main window in logical pixels, matching
/// `tauri.conf.json`.
const DESIGN: (f64, f64) = (1000.0, 680.0);

/// The minimum content size, in logical pixels as the window holds it, a fit
/// last applied to the main window; `None` while it is still the configured
/// design minimum.
static APPLIED_MINIMUM: Mutex<Option<(f64, f64)>> = Mutex::new(None);

/// The minimum in force, in physical pixels at `scale`: a lowered logical
/// minimum covers a different number of pixels once the scale changes.
fn minimum_in_force(applied: Option<(f64, f64)>, scale: f64, design: (f64, f64)) -> (f64, f64) {
    applied.map_or(design, |(width, height)| {
        ((width * scale).round(), (height * scale).round())
    })
}

/// A rectangle in physical pixels: origin and size.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// What to apply, in physical pixels: the minimum content size, a new
/// content size when the frame must shrink or may grow back, and a new frame
/// origin when it must move. A move alone leaves the size as it is.
#[derive(Debug, PartialEq)]
struct Fit {
    minimum: (f64, f64),
    inner: Option<(f64, f64)>,
    origin: Option<(f64, f64)>,
}

/// How a window whose frame is `outer` (with `chrome` between its frame and
/// its content) comes to lie inside `work`. A window below the design size
/// grows back toward it where the work area allows, and the minimum follows
/// the work area (`applied_minimum` is the one in force) even when the user
/// already resized the window. Everything is in physical pixels, so a fitted
/// frame measures the same on the next call. `None` when nothing changes or
/// the work area cannot hold any content (a monitor mid-change can report
/// one), so a bad reading never shrinks the window.
fn fitted(
    work: Rect,
    outer: Rect,
    chrome: (f64, f64),
    design: (f64, f64),
    applied_minimum: (f64, f64),
) -> Option<Fit> {
    let finite = [work.x, work.y, work.width, work.height, chrome.0, chrome.1]
        .iter()
        .all(|value| value.is_finite());
    let room = (
        (work.width - chrome.0).floor(),
        (work.height - chrome.1).floor(),
    );
    if !(finite && room.0 >= 1.0 && room.1 >= 1.0) {
        return None;
    }
    let minimum = (design.0.min(room.0), design.1.min(room.1));
    let width = outer.width.max(design.0 + chrome.0).min(work.width);
    let height = outer.height.max(design.1 + chrome.1).min(work.height);
    let clamp = |at: f64, size: f64, start: f64, span: f64| at.max(start).min(start + span - size);
    let origin = (
        clamp(outer.x, width, work.x, work.width),
        clamp(outer.y, height, work.y, work.height),
    );
    let inner = (width != outer.width || height != outer.height)
        .then(|| ((width - chrome.0).floor(), (height - chrome.1).floor()));
    let origin = (origin != (outer.x, outer.y)).then_some(origin);
    if inner.is_none() && origin.is_none() && minimum == applied_minimum {
        return None;
    }
    Some(Fit {
        minimum,
        inner,
        origin,
    })
}

/// What a fit measures, in physical pixels: the work area, the window frame,
/// the chrome between frame and content, the design size, and the scale.
type Measured = (Rect, Rect, (f64, f64), (f64, f64), f64);

/// Measures the main window; `None` for a maximised or full-screen window,
/// when the monitor can't be read, or mid-way through a move between
/// displays, when the window's coordinates and the monitor's are in different
/// spaces (the next show fits it).
fn measure(window: &WebviewWindow) -> Option<Measured> {
    if window.is_maximized().unwrap_or(false) || window.is_fullscreen().unwrap_or(false) {
        return None;
    }
    let monitor = window.current_monitor().ok().flatten()?;
    let scale = window.scale_factor().ok()?;
    if monitor.scale_factor() != scale {
        return None;
    }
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
}

/// Shrinks and moves a normal (not maximised or full-screen) main window so it
/// lies inside the work area of the display it is on, and grows it back
/// toward the design size where that work area allows. On macOS the monitor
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
    let Some((work, outer, chrome, design, scale)) = measured else {
        return;
    };
    let mut applied_minimum = APPLIED_MINIMUM
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let in_force = minimum_in_force(*applied_minimum, scale, design);
    let Some(Fit {
        minimum,
        inner,
        origin,
    }) = fitted(work, outer, chrome, design, in_force)
    else {
        return;
    };
    let mut applied = true;
    if minimum != in_force {
        let logical = if minimum == design {
            None
        } else {
            Some((minimum.0 / scale, minimum.1 / scale))
        };
        let (width, height) = logical.unwrap_or(DESIGN);
        applied = window
            .set_min_size(Some(LogicalSize::new(width, height)))
            .is_ok();
        if applied {
            *applied_minimum = logical;
        }
    }
    drop(applied_minimum);
    applied = applied
        && inner.is_none_or(|(width, height)| {
            window
                .set_size(PhysicalSize::new(width as u32, height as u32))
                .is_ok()
        })
        && origin.is_none_or(|(x, y)| {
            window
                .set_position(PhysicalPosition::new(x as i32, y as i32))
                .is_ok()
        });
    if applied {
        log::info!("Main window fitted to the work area");
    } else {
        log::warn!("Could not fit the main window to the work area");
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
    const LAPTOP: Rect = work(1920.0, 1008.0);
    const LARGE: Rect = work(3840.0, 2088.0);

    const fn work(width: f64, height: f64) -> Rect {
        Rect {
            x: 0.0,
            y: 0.0,
            width,
            height,
        }
    }

    /// The frame the window manager reports after `fit` is applied to `outer`.
    fn applied(outer: Rect, fit: &Fit) -> Rect {
        let (x, y) = fit.origin.unwrap_or((outer.x, outer.y));
        let (width, height) = fit.inner.map_or((outer.width, outer.height), |inner| {
            (inner.0 + CHROME.0, inner.1 + CHROME.1)
        });
        Rect {
            x,
            y,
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
        assert_eq!(fitted(LARGE, centred, CHROME, DESIGN_150, DESIGN_150), None);
    }

    #[test]
    fn the_bottom_row_clears_the_taskbar_on_a_150_percent_laptop() {
        let centred = Rect {
            x: 202.0,
            y: 6.0,
            ..FRAME
        };
        let fit = fitted(LAPTOP, centred, CHROME, DESIGN_150, DESIGN_150).unwrap();
        let inner = fit.inner.expect("the window must shrink");
        let (_, y) = fit.origin.expect("the window must move up");
        assert_eq!(inner.0, 1500.0);
        assert!(
            y >= 0.0 && y + inner.1 + CHROME.1 <= 1008.0,
            "the bottom row would sit under the taskbar"
        );
        assert_eq!(fit.minimum, inner);
    }

    #[test]
    fn a_window_fitted_to_a_small_screen_is_left_alone_on_the_next_show() {
        let centred = Rect {
            x: 202.0,
            y: 6.0,
            ..FRAME
        };
        let fit = fitted(LAPTOP, centred, CHROME, DESIGN_150, DESIGN_150).unwrap();
        let fitted_frame = applied(centred, &fit);
        assert_eq!(
            fitted(LAPTOP, fitted_frame, CHROME, DESIGN_150, fit.minimum),
            None
        );
    }

    #[test]
    fn a_window_dragged_past_the_edge_moves_back_without_resizing() {
        let low = Rect {
            x: 300.0,
            y: 1500.0,
            ..FRAME
        };
        let fit = fitted(LARGE, low, CHROME, DESIGN_150, DESIGN_150).unwrap();
        assert_eq!(
            fit,
            Fit {
                minimum: DESIGN_150,
                inner: None,
                origin: Some((300.0, 2088.0 - 1067.0)),
            }
        );
    }

    #[test]
    fn a_shrunk_window_grows_back_to_the_design_size_on_a_larger_screen() {
        let small = fitted(LAPTOP, FRAME, CHROME, DESIGN_150, DESIGN_150).unwrap();
        let shrunk = applied(FRAME, &small);
        let large = fitted(LARGE, shrunk, CHROME, DESIGN_150, small.minimum).unwrap();
        assert_eq!(large.minimum, DESIGN_150);
        assert_eq!(large.inner.unwrap(), DESIGN_150);
        let grown = applied(shrunk, &large);
        assert_eq!(fitted(LARGE, grown, CHROME, DESIGN_150, DESIGN_150), None);
    }

    #[test]
    fn the_design_minimum_returns_after_the_user_enlarged_the_window() {
        let enlarged = Rect {
            x: 400.0,
            y: 200.0,
            width: 1800.0,
            height: 1200.0,
        };
        let fit = fitted(LARGE, enlarged, CHROME, DESIGN_150, (1500.0, 961.0)).unwrap();
        assert_eq!(
            fit,
            Fit {
                minimum: DESIGN_150,
                inner: None,
                origin: None,
            }
        );
    }

    #[test]
    fn a_shrunk_window_grows_only_as_far_as_the_screen_allows() {
        let shrunk = Rect {
            height: 900.0,
            ..FRAME
        };
        let fit = fitted(
            work(3840.0, 1000.0),
            shrunk,
            CHROME,
            DESIGN_150,
            (1500.0, 853.0),
        )
        .unwrap();
        assert_eq!(fit.inner.unwrap(), (1500.0, 953.0));
        assert_eq!(fit.minimum, (1500.0, 953.0));
    }

    #[test]
    fn a_lowered_minimum_follows_a_larger_but_still_small_screen() {
        let small = fitted(LAPTOP, FRAME, CHROME, DESIGN_150, DESIGN_150).unwrap();
        let enlarged_by_hand = Rect {
            x: 0.0,
            y: 0.0,
            width: 1516.0,
            height: 1040.0,
        };
        let fit = fitted(
            work(3840.0, 1040.0),
            enlarged_by_hand,
            CHROME,
            DESIGN_150,
            small.minimum,
        )
        .unwrap();
        assert_eq!(
            fit,
            Fit {
                minimum: (1500.0, 993.0),
                inner: None,
                origin: None,
            }
        );
    }

    #[test]
    fn an_unusable_work_area_changes_nothing() {
        assert_eq!(
            fitted(work(0.0, 0.0), FRAME, CHROME, DESIGN_150, DESIGN_150),
            None
        );
        assert_eq!(
            fitted(work(3840.0, 47.5), FRAME, CHROME, DESIGN_150, DESIGN_150),
            None
        );
        assert_eq!(
            fitted(
                work(f64::NAN, 2088.0),
                FRAME,
                CHROME,
                DESIGN_150,
                DESIGN_150
            ),
            None
        );
    }

    #[test]
    fn a_lowered_minimum_is_reapplied_after_the_scale_changes() {
        // A minimum lowered to 900x600 pixels at 200% holds 450x300 points; on
        // a 100% screen with the same room it must become 900x600 again.
        let room = work(916.0, 647.0);
        let outer = Rect {
            x: 0.0,
            y: 0.0,
            width: 916.0,
            height: 647.0,
        };
        let in_force = minimum_in_force(Some((450.0, 300.0)), 1.0, (1000.0, 680.0));
        let fit = fitted(room, outer, CHROME, (1000.0, 680.0), in_force).unwrap();
        assert_eq!(fit.minimum, (900.0, 600.0));
        let settled = minimum_in_force(Some((900.0, 600.0)), 1.0, (1000.0, 680.0));
        assert_eq!(fitted(room, outer, CHROME, (1000.0, 680.0), settled), None);
    }
}
