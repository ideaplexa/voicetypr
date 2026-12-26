#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct DesktopArea {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) width: f64,
    pub(super) height: f64,
}

impl DesktopArea {
    pub(super) const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

pub(super) fn calculate_pill_position(
    position: &str,
    desktop_area: DesktopArea,
    edge_offset: f64,
) -> (f64, f64) {
    let pill_width = crate::pill::geometry::LEGACY_WIDTH;
    let pill_height = crate::pill::geometry::LEGACY_HEIGHT;

    // Horizontal position: left, center, or right
    let x = if position.ends_with("-left") {
        desktop_area.x + edge_offset
    } else if position.ends_with("-right") {
        desktop_area.x + desktop_area.width - pill_width - edge_offset
    } else {
        // center (default)
        desktop_area.x + (desktop_area.width - pill_width) / 2.0
    };

    // Vertical position: top or bottom
    let y = if position.starts_with("top-") {
        desktop_area.y + edge_offset
    } else {
        // bottom (default)
        desktop_area.y + desktop_area.height - pill_height - edge_offset
    };

    (x, y)
}

#[cfg(target_os = "macos")]
pub(super) fn constrain_window_position(
    position: (f64, f64),
    window_size: (f64, f64),
    desktop_area: DesktopArea,
) -> (f64, f64) {
    let max_x = (desktop_area.x + desktop_area.width - window_size.0).max(desktop_area.x);
    let max_y = (desktop_area.y + desktop_area.height - window_size.1).max(desktop_area.y);
    (
        position.0.clamp(desktop_area.x, max_x),
        position.1.clamp(desktop_area.y, max_y),
    )
}

pub(super) fn logical_desktop_area(
    physical_x: i32,
    physical_y: i32,
    physical_width: u32,
    physical_height: u32,
    scale_factor: f64,
) -> Option<DesktopArea> {
    if !scale_factor.is_finite()
        || scale_factor <= 0.0
        || physical_width == 0
        || physical_height == 0
    {
        return None;
    }

    Some(DesktopArea::new(
        physical_x as f64 / scale_factor,
        physical_y as f64 / scale_factor,
        physical_width as f64 / scale_factor,
        physical_height as f64 / scale_factor,
    ))
}
