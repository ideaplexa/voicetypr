use super::{
    calculate_pill_position, logical_desktop_area, needs_pill_creation, should_precreate_pill,
    DesktopArea,
};

fn full_screen() -> DesktopArea {
    DesktopArea::new(0.0, 0.0, 1920.0, 1080.0)
}

// Screen: 1920x1080, pill: 260x64, edge_offset: 10
// x_left = 10, x_center = 830, x_right = 1650
// y_top = 10, y_bottom = 1006

#[test]
fn pill_creation_is_idempotent() {
    assert!(needs_pill_creation(false));
    assert!(!needs_pill_creation(true));
}

#[test]
fn precreate_is_skipped_for_never_mode() {
    assert!(!should_precreate_pill("never"));
    assert!(should_precreate_pill("when_recording"));
    assert!(should_precreate_pill("always"));
}

#[test]
fn taskbar_selection_keeps_ten_pixel_offset() {
    let full = (-1920, 0, 1920, 1080);
    for work in [(-1920, 0, 1920, 1040), (-1880, 0, 1880, 1080), full] {
        let selected = crate::pill::positioning::select_area(work, full);
        for scale in [1.0, 2.0] {
            let area = logical_desktop_area(selected.0, selected.1, selected.2, selected.3, scale)
                .unwrap();
            let position = calculate_pill_position("bottom-left", area, 10.0);
            assert_eq!(position.0, area.x + 10.0);
            assert_eq!(
                position.1 + crate::pill::geometry::LEGACY_HEIGHT,
                area.y + area.height - 10.0
            );
        }
    }
}

#[test]
fn calculate_pill_position_top_left() {
    let (x, y) = calculate_pill_position("top-left", full_screen(), 10.0);
    assert_eq!(x, 10.0);
    assert_eq!(y, 10.0);
}

#[test]
fn calculate_pill_position_top_center() {
    let (x, y) = calculate_pill_position("top-center", full_screen(), 10.0);
    assert_eq!(x, 830.0);
    assert_eq!(y, 10.0);
}

#[test]
fn calculate_pill_position_top_right() {
    let (x, y) = calculate_pill_position("top-right", full_screen(), 10.0);
    assert_eq!(x, 1650.0);
    assert_eq!(y, 10.0);
}

#[test]
fn calculate_pill_position_bottom_left() {
    let (x, y) = calculate_pill_position("bottom-left", full_screen(), 10.0);
    assert_eq!(x, 10.0);
    assert_eq!(y, 1006.0);
}

#[test]
fn calculate_pill_position_bottom_center() {
    let (x, y) = calculate_pill_position("bottom-center", full_screen(), 10.0);
    assert_eq!(x, 830.0);
    assert_eq!(y, 1006.0);
}

#[test]
fn calculate_pill_position_bottom_right() {
    let (x, y) = calculate_pill_position("bottom-right", full_screen(), 10.0);
    assert_eq!(x, 1650.0);
    assert_eq!(y, 1006.0);
}

#[test]
fn calculate_pill_position_defaults_to_bottom_center() {
    let (x, y) = calculate_pill_position("unknown", full_screen(), 10.0);
    assert_eq!(x, 830.0);
    assert_eq!(y, 1006.0);
}

#[test]
fn calculate_pill_position_with_custom_offset() {
    // Test with 50px offset
    let (x, y) = calculate_pill_position("bottom-left", full_screen(), 50.0);
    assert_eq!(x, 50.0);
    assert_eq!(y, 966.0); // 1080 - 64 - 50
}

#[test]
fn bottom_pill_uses_visible_area_above_dock() {
    // 1024x768 display with a 25px menu bar and 47px bottom Dock.
    let visible_area = DesktopArea::new(0.0, 25.0, 1024.0, 696.0);
    assert_eq!(
        calculate_pill_position("bottom-center", visible_area, 10.0),
        (382.0, 647.0)
    );
}

#[test]
fn pill_position_preserves_offset_on_nonzero_monitor_origin() {
    let visible_area = DesktopArea::new(-1440.0, 20.0, 1440.0, 840.0);
    assert_eq!(
        calculate_pill_position("bottom-right", visible_area, 50.0),
        (-310.0, 746.0)
    );
}

#[test]
fn physical_work_area_converts_to_logical_global_coordinates() {
    assert_eq!(
        logical_desktop_area(-2880, 50, 2880, 1680, 2.0),
        Some(DesktopArea::new(-1440.0, 25.0, 1440.0, 840.0))
    );
}

#[test]
fn invalid_work_area_is_rejected_for_full_monitor_fallback() {
    assert_eq!(logical_desktop_area(0, 0, 0, 1080, 1.0), None);
    assert_eq!(logical_desktop_area(0, 0, 1920, 1080, 0.0), None);
    assert_eq!(logical_desktop_area(0, 0, 1920, 1080, f64::NAN), None);
}
