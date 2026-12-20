//! EWMH dock/panel detection, strut validation, and workarea computation.
//!
//! Supports `_NET_WM_WINDOW_TYPE_DOCK`, `_NET_WM_STRUT_PARTIAL`, and legacy
//! `_NET_WM_STRUT` fallback using EWMH root-window coordinate semantics.

use crate::ewmh::EwmhAtoms;
use crate::layout::Rect;
use crate::monitor::{Monitor, MonitorId};
use crate::x11::X11Error;
use std::collections::HashMap;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt, Window};

/// Reservation along a single screen edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StrutEdge {
    /// Reserved thickness in pixels from the corresponding root screen edge.
    pub thickness: u32,
    /// Optional inclusive `[start, end]` span along the orthogonal axis in root coordinates.
    /// `None` represents a full-edge reservation (from legacy `_NET_WM_STRUT`).
    pub range: Option<(u32, u32)>,
}

/// Validated strut reservations across all four root-screen edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DockStrut {
    pub left: StrutEdge,
    pub right: StrutEdge,
    pub top: StrutEdge,
    pub bottom: StrutEdge,
}

impl DockStrut {
    /// Returns `true` when no edge reserves any screen space.
    pub fn is_empty(&self) -> bool {
        self.left.thickness == 0
            && self.right.thickness == 0
            && self.top.thickness == 0
            && self.bottom.thickness == 0
    }
}

/// Metadata tracked for an active external EWMH dock/panel window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockWindow {
    /// X11 window ID of the dock.
    pub window: Window,
    /// Last observed window geometry in root coordinates.
    pub rect: Rect,
    /// Effective validated strut reservations for this dock.
    pub strut: DockStrut,
    /// Whether the dock window has `override_redirect` enabled.
    pub override_redirect: bool,
}

/// Central registry and workarea cache for external EWMH dock windows.
#[derive(Debug, Default, Clone)]
pub struct DockState {
    /// Active dock windows keyed by X11 Window ID.
    pub docks: HashMap<Window, DockWindow>,
    /// Per-monitor usable rectangles from the last layout sync.
    pub last_monitor_workareas: Vec<(MonitorId, Rect)>,
    /// Last `_NET_WORKAREA` rectangle published on the root window.
    pub last_published_workarea: Option<Rect>,
}

impl DockState {
    /// Returns `true` if `window` is currently tracked as an external dock.
    pub fn contains(&self, window: Window) -> bool {
        self.docks.contains_key(&window)
    }
}

/// Checks whether a window's `_NET_WM_WINDOW_TYPE` includes `_NET_WM_WINDOW_TYPE_DOCK`.
pub fn is_dock_window(
    conn: &impl Connection,
    window: Window,
    atoms: &EwmhAtoms,
) -> Result<bool, X11Error> {
    let prop = conn
        .get_property(
            false,
            window,
            atoms.net_wm_window_type,
            AtomEnum::ATOM,
            0,
            64,
        )?
        .reply()?;

    if prop.type_ != AtomEnum::ATOM.into() || prop.format != 32 {
        return Ok(false);
    }

    Ok(prop
        .value32()
        .is_some_and(|mut iter| iter.any(|atom| atom == atoms.net_wm_window_type_dock)))
}

fn validate_partial_edge(thickness: u32, start: u32, end: u32) -> Option<StrutEdge> {
    if thickness == 0 {
        return Some(StrutEdge::default());
    }
    // Reject inverted ranges or uninitialized 0..0 partial ranges when thickness > 0.
    if start > end || (start == 0 && end == 0) {
        return None;
    }
    Some(StrutEdge {
        thickness,
        range: Some((start, end)),
    })
}

/// Validates and parses a raw `_NET_WM_STRUT_PARTIAL` property payload.
///
/// Rejects wrong property type/format/length, signed-wrap values (`> i32::MAX`),
/// inverted edge ranges (`start > end`), and zero-range (`0..0`) non-zero struts.
pub fn parse_strut_partial(
    prop_type: Atom,
    format: u8,
    bytes_after: u32,
    values: &[u32],
) -> Option<DockStrut> {
    if prop_type != AtomEnum::CARDINAL.into()
        || format != 32
        || bytes_after != 0
        || values.len() != 12
    {
        return None;
    }
    if values.iter().any(|&v| v > i32::MAX as u32) {
        return None;
    }

    let left = validate_partial_edge(values[0], values[4], values[5])?;
    let right = validate_partial_edge(values[1], values[6], values[7])?;
    let top = validate_partial_edge(values[2], values[8], values[9])?;
    let bottom = validate_partial_edge(values[3], values[10], values[11])?;

    Some(DockStrut {
        left,
        right,
        top,
        bottom,
    })
}

/// Validates and parses a legacy `_NET_WM_STRUT` property payload (`[left, right, top, bottom]`).
pub fn parse_strut_legacy(
    prop_type: Atom,
    format: u8,
    bytes_after: u32,
    values: &[u32],
) -> Option<DockStrut> {
    if prop_type != AtomEnum::CARDINAL.into()
        || format != 32
        || bytes_after != 0
        || values.len() != 4
    {
        return None;
    }
    if values.iter().any(|&v| v > i32::MAX as u32) {
        return None;
    }

    let edge = |thickness: u32| StrutEdge {
        thickness,
        range: None,
    };

    Some(DockStrut {
        left: edge(values[0]),
        right: edge(values[1]),
        top: edge(values[2]),
        bottom: edge(values[3]),
    })
}

/// Reads and validates a dock window's effective strut reservation, preferring
/// `_NET_WM_STRUT_PARTIAL` and falling back to `_NET_WM_STRUT` when absent or unusable.
pub fn read_dock_strut(
    conn: &impl Connection,
    window: Window,
    atoms: &EwmhAtoms,
) -> Result<DockStrut, X11Error> {
    let partial = conn
        .get_property(
            false,
            window,
            atoms.net_wm_strut_partial,
            AtomEnum::CARDINAL,
            0,
            16,
        )?
        .reply()?;

    if let Some(vals_iter) = partial.value32() {
        let vals: Vec<u32> = vals_iter.collect();
        if let Some(strut) =
            parse_strut_partial(partial.type_, partial.format, partial.bytes_after, &vals)
        {
            return Ok(strut);
        }
    }

    let legacy = conn
        .get_property(false, window, atoms.net_wm_strut, AtomEnum::CARDINAL, 0, 8)?
        .reply()?;

    if let Some(vals_iter) = legacy.value32() {
        let vals: Vec<u32> = vals_iter.collect();
        if let Some(strut) =
            parse_strut_legacy(legacy.type_, legacy.format, legacy.bytes_after, &vals)
        {
            return Ok(strut);
        }
    }

    Ok(DockStrut::default())
}

#[derive(Debug, Clone, Copy)]
struct WorkareaBounds {
    left: i64,
    right: i64,
    top: i64,
    bottom: i64,
}

fn edge_span_exclusive(range: Option<(u32, u32)>, screen_limit: i64) -> (i64, i64) {
    match range {
        None => (0, screen_limit),
        Some((start, end)) => {
            let s = (start as i64).clamp(0, screen_limit);
            let e = (end as i64).saturating_add(1).clamp(0, screen_limit);
            (s, e)
        }
    }
}

fn apply_strut_to_bounds(
    strut: &DockStrut,
    mon_bounds: WorkareaBounds,
    screen_w: i64,
    screen_h: i64,
    bounds: &mut WorkareaBounds,
) {
    if strut.left.thickness > 0 {
        let (y1, y2) = edge_span_exclusive(strut.left.range, screen_h);
        let x2 = (strut.left.thickness as i64).min(screen_w);
        if y1 < y2 && y1 < mon_bounds.bottom && y2 > mon_bounds.top && x2 > mon_bounds.left {
            bounds.left = bounds.left.max(x2.min(mon_bounds.right));
        }
    }

    if strut.right.thickness > 0 {
        let (y1, y2) = edge_span_exclusive(strut.right.range, screen_h);
        let x1 = (screen_w - strut.right.thickness as i64).max(0);
        if y1 < y2
            && y1 < mon_bounds.bottom
            && y2 > mon_bounds.top
            && x1 < mon_bounds.right
            && screen_w > mon_bounds.left
        {
            bounds.right = bounds.right.min(x1.max(mon_bounds.left));
        }
    }

    if strut.top.thickness > 0 {
        let (x1, x2) = edge_span_exclusive(strut.top.range, screen_w);
        let y2 = (strut.top.thickness as i64).min(screen_h);
        if x1 < x2 && x1 < mon_bounds.right && x2 > mon_bounds.left && y2 > mon_bounds.top {
            bounds.top = bounds.top.max(y2.min(mon_bounds.bottom));
        }
    }

    if strut.bottom.thickness > 0 {
        let (x1, x2) = edge_span_exclusive(strut.bottom.range, screen_w);
        let y1 = (screen_h - strut.bottom.thickness as i64).max(0);
        if x1 < x2
            && x1 < mon_bounds.right
            && x2 > mon_bounds.left
            && y1 < mon_bounds.bottom
            && screen_h > mon_bounds.top
        {
            bounds.bottom = bounds.bottom.min(y1.max(mon_bounds.top));
        }
    }
}

/// Computes the effective usable tiling rectangle for a monitor, composing Tilo's
/// built-in statusbar (if active on `mon`) with all external dock reservations.
///
/// Reservations are evaluated in EWMH root-window coordinates, clamped to `mon`
/// bounds, and constrained to guarantee non-zero (`>= 1x1`) layout dimensions.
pub fn compute_monitor_usable_rect<'a>(
    mon: &Monitor,
    statusbar_rect: Option<Rect>,
    docks: impl Iterator<Item = &'a DockWindow>,
    screen_w: u16,
    screen_h: u16,
) -> Rect {
    let statusbar = statusbar_rect.map(|bar| {
        let pos = if bar.y <= mon.y {
            crate::bar::BarPosition::Top
        } else {
            crate::bar::BarPosition::Bottom
        };
        (bar, pos)
    });
    compute_monitor_usable_rect_with_position(mon, statusbar, docks, screen_w, screen_h)
}

/// Computes the effective usable tiling rectangle for a monitor, using an explicit
/// [`crate::bar::BarPosition`] for Tilo's built-in statusbar.
pub fn compute_monitor_usable_rect_with_position<'a>(
    mon: &Monitor,
    statusbar: Option<(Rect, crate::bar::BarPosition)>,
    docks: impl Iterator<Item = &'a DockWindow>,
    screen_w: u16,
    screen_h: u16,
) -> Rect {
    if mon.width == 0 || mon.height == 0 {
        return Rect::new(mon.x, mon.y, mon.width.max(1), mon.height.max(1));
    }

    let mx1 = mon.x as i64;
    let mx2 = mx1 + mon.width as i64;
    let my1 = mon.y as i64;
    let my2 = my1 + mon.height as i64;
    let mon_bounds = WorkareaBounds {
        left: mx1,
        right: mx2,
        top: my1,
        bottom: my2,
    };

    let mut bounds = mon_bounds;

    if let Some((bar, position)) = statusbar {
        match position {
            crate::bar::BarPosition::Top => {
                let bar_bottom = (bar.y as i64 + bar.height as i64).clamp(my1, my2);
                bounds.top = bounds.top.max(bar_bottom);
            }
            crate::bar::BarPosition::Bottom => {
                let bar_top = (bar.y as i64).clamp(my1, my2);
                bounds.bottom = bounds.bottom.min(bar_top);
            }
        }
    }

    let sw = (screen_w as i64).max(mx2);
    let sh = (screen_h as i64).max(my2);
    for dock in docks {
        if !dock.strut.is_empty() {
            apply_strut_to_bounds(&dock.strut, mon_bounds, sw, sh, &mut bounds);
        }
    }

    let x1 = bounds.left.clamp(mx1, mx2 - 1);
    let x2 = bounds.right.clamp(x1 + 1, mx2);
    let y1 = bounds.top.clamp(my1, my2 - 1);
    let y2 = bounds.bottom.clamp(y1 + 1, my2);

    Rect::new(x1 as i32, y1 as i32, (x2 - x1) as u32, (y2 - y1) as u32)
}

/// Computes the desktop-wide `_NET_WORKAREA` rectangle from per-monitor usable areas.
pub fn compute_root_workarea(monitor_usable_rects: &[Rect], screen_w: u16, screen_h: u16) -> Rect {
    if monitor_usable_rects.is_empty() {
        return Rect::new(0, 0, u32::from(screen_w).max(1), u32::from(screen_h).max(1));
    }

    let mut min_x = i64::MAX;
    let mut min_y = i64::MAX;
    let mut max_x = i64::MIN;
    let mut max_y = i64::MIN;

    for r in monitor_usable_rects {
        let x1 = (r.x as i64).max(0);
        let y1 = (r.y as i64).max(0);
        let x2 = x1 + (r.width as i64).max(1);
        let y2 = y1 + (r.height as i64).max(1);
        min_x = min_x.min(x1);
        min_y = min_y.min(y1);
        max_x = max_x.max(x2);
        max_y = max_y.max(y2);
    }

    let sw = (screen_w as i64).max(max_x).max(1);
    let sh = (screen_h as i64).max(max_y).max(1);
    let x1 = min_x.clamp(0, sw - 1);
    let y1 = min_y.clamp(0, sh - 1);
    let x2 = max_x.clamp(x1 + 1, sw);
    let y2 = max_y.clamp(y1 + 1, sh);

    Rect::new(x1 as i32, y1 as i32, (x2 - x1) as u32, (y2 - y1) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use x11rb::protocol::xproto::AtomEnum;

    fn cardinal() -> Atom {
        AtomEnum::CARDINAL.into()
    }

    #[test]
    fn test_parse_strut_partial_all_edges_and_ranges() {
        let vals = [
            48, 64, 28, 36, // left, right, top, bottom
            100, 700, // left_start_y, left_end_y
            50, 750, // right_start_y, right_end_y
            0, 1919, // top_start_x, top_end_x
            1920, 3839, // bottom_start_x, bottom_end_x
        ];
        let strut = parse_strut_partial(cardinal(), 32, 0, &vals).expect("valid partial strut");
        assert_eq!(
            strut.left,
            StrutEdge {
                thickness: 48,
                range: Some((100, 700))
            }
        );
        assert_eq!(
            strut.right,
            StrutEdge {
                thickness: 64,
                range: Some((50, 750))
            }
        );
        assert_eq!(
            strut.top,
            StrutEdge {
                thickness: 28,
                range: Some((0, 1919))
            }
        );
        assert_eq!(
            strut.bottom,
            StrutEdge {
                thickness: 36,
                range: Some((1920, 3839))
            }
        );
    }

    #[test]
    fn test_parse_strut_partial_rejects_malformed_inputs() {
        let valid = [0, 0, 24, 0, 0, 0, 0, 0, 0, 999, 0, 0];
        // Wrong type, format, bytes_after, length
        assert!(parse_strut_partial(AtomEnum::ATOM.into(), 32, 0, &valid).is_none());
        assert!(parse_strut_partial(cardinal(), 16, 0, &valid).is_none());
        assert!(parse_strut_partial(cardinal(), 32, 4, &valid).is_none());
        assert!(parse_strut_partial(cardinal(), 32, 0, &valid[..11]).is_none());
        assert!(parse_strut_partial(cardinal(), 32, 0, &[0; 13]).is_none());

        // Inverted range start > end
        let inverted = [0, 0, 24, 0, 0, 0, 0, 0, 500, 100, 0, 0];
        assert!(parse_strut_partial(cardinal(), 32, 0, &inverted).is_none());

        // Unusable zero-range when thickness > 0
        let zero_range = [0, 0, 24, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert!(parse_strut_partial(cardinal(), 32, 0, &zero_range).is_none());

        // Signed wrap / absurd cardinal (> i32::MAX)
        let negative_wrap = [0, 0, u32::MAX, 0, 0, 0, 0, 0, 0, 999, 0, 0];
        assert!(parse_strut_partial(cardinal(), 32, 0, &negative_wrap).is_none());

        // All-zero partial strut is valid (e.g., hidden autohide dock)
        let all_zero = [0; 12];
        assert_eq!(
            parse_strut_partial(cardinal(), 32, 0, &all_zero),
            Some(DockStrut::default())
        );
    }

    #[test]
    fn test_parse_strut_legacy_validation() {
        let legacy = [10, 20, 30, 40];
        let parsed = parse_strut_legacy(cardinal(), 32, 0, &legacy).expect("valid legacy strut");
        assert_eq!(
            parsed.top,
            StrutEdge {
                thickness: 30,
                range: None
            }
        );
        assert!(parse_strut_legacy(AtomEnum::WINDOW.into(), 32, 0, &legacy).is_none());
        assert!(parse_strut_legacy(cardinal(), 8, 0, &legacy).is_none());
        assert!(parse_strut_legacy(cardinal(), 32, 0, &[1, 2, 3]).is_none());
        assert!(parse_strut_legacy(cardinal(), 32, 0, &[u32::MAX, 0, 0, 0]).is_none());
    }

    #[test]
    fn test_compute_monitor_usable_rect_clamping_and_composition() {
        let mon = Monitor::new_primary(0, 0, 0, 1000, 800);
        let dock_top = DockWindow {
            window: 10,
            rect: Rect::new(0, 0, 1000, 40),
            strut: DockStrut {
                top: StrutEdge {
                    thickness: 40,
                    range: Some((0, 999)),
                },
                ..Default::default()
            },
            override_redirect: false,
        };
        let dock_bottom = DockWindow {
            window: 11,
            rect: Rect::new(200, 764, 600, 36),
            strut: DockStrut {
                bottom: StrutEdge {
                    thickness: 36,
                    range: Some((200, 799)),
                },
                ..Default::default()
            },
            override_redirect: false,
        };
        let dock_sides = DockWindow {
            window: 12,
            rect: Rect::new(0, 0, 48, 800),
            strut: DockStrut {
                left: StrutEdge {
                    thickness: 48,
                    range: None,
                },
                right: StrutEdge {
                    thickness: 52,
                    range: None,
                },
                ..Default::default()
            },
            override_redirect: false,
        };

        // Compose with built-in statusbar (height 24 at top) -> must NOT double-count with top 40px dock
        let bar_rect = Some(Rect::new(0, 0, 1000, 24));
        let docks = [dock_top, dock_bottom, dock_sides];
        let usable = compute_monitor_usable_rect(&mon, bar_rect, docks.iter(), 1000, 800);
        assert_eq!(usable, Rect::new(48, 40, 900, 724));

        // Oversized conflicting struts must clamp to monitor bounds and keep >= 1x1 dimensions
        let huge = DockWindow {
            window: 13,
            rect: Rect::new(0, 0, 1000, 800),
            strut: DockStrut {
                left: StrutEdge {
                    thickness: 900,
                    range: None,
                },
                right: StrutEdge {
                    thickness: 900,
                    range: None,
                },
                top: StrutEdge {
                    thickness: 900,
                    range: None,
                },
                bottom: StrutEdge {
                    thickness: 900,
                    range: None,
                },
            },
            override_redirect: false,
        };
        let clamped = compute_monitor_usable_rect(&mon, None, [huge].iter(), 1000, 800);
        assert!(clamped.x >= mon.x && clamped.x < mon.x + mon.width as i32);
        assert!(clamped.y >= mon.y && clamped.y < mon.y + mon.height as i32);
        assert!(clamped.width >= 1 && clamped.height >= 1);
        assert!(clamped.x + clamped.width as i32 <= mon.x + mon.width as i32);
        assert!(clamped.y + clamped.height as i32 <= mon.y + mon.height as i32);
    }

    #[test]
    fn test_compute_monitor_usable_rect_multi_monitor_root_coords() {
        // Screen 3840x1180: Mon 0 at (0, 0, 1920, 1080), Mon 1 at (1920, 100, 1920, 1080)
        let mon0 = Monitor::new(0, 0, 0, 1920, 1080, 1, true);
        let mon1 = Monitor::new(1, 1920, 100, 1920, 1080, 10, false);

        // Top panel on Mon 1 (y=100..130 => root top=130) + bottom panel on Mon 0 (y=1044..1080 => root bottom=1180-1044=136)
        let panel_mon1_top = DockWindow {
            window: 20,
            rect: Rect::new(1920, 100, 1920, 30),
            strut: DockStrut {
                top: StrutEdge {
                    thickness: 130,
                    range: Some((1920, 3839)),
                },
                ..Default::default()
            },
            override_redirect: false,
        };
        let panel_mon0_bottom = DockWindow {
            window: 21,
            rect: Rect::new(0, 1044, 1920, 36),
            strut: DockStrut {
                bottom: StrutEdge {
                    thickness: 136,
                    range: Some((0, 1919)),
                },
                ..Default::default()
            },
            override_redirect: false,
        };

        let docks = [panel_mon1_top, panel_mon0_bottom];
        let u0 = compute_monitor_usable_rect(&mon0, None, docks.iter(), 3840, 1180);
        let u1 = compute_monitor_usable_rect(&mon1, None, docks.iter(), 3840, 1180);

        assert_eq!(u0, Rect::new(0, 0, 1920, 1044));
        assert_eq!(u1, Rect::new(1920, 130, 1920, 1050));
    }

    #[test]
    fn test_compute_monitor_usable_rect_all_bar_positions() {
        let mon = Monitor::new(0, 0, 0, 1920, 1080, 1, true);
        let empty: [DockWindow; 0] = [];

        let top_bar = crate::bar::BarPosition::Top.rect_for_bounds(0, 0, 1920, 1080, 24);
        assert_eq!(
            compute_monitor_usable_rect_with_position(
                &mon,
                Some((top_bar, crate::bar::BarPosition::Top)),
                empty.iter(),
                1920,
                1080
            ),
            Rect::new(0, 24, 1920, 1056)
        );

        let bottom_bar = crate::bar::BarPosition::Bottom.rect_for_bounds(0, 0, 1920, 1080, 28);
        assert_eq!(
            compute_monitor_usable_rect_with_position(
                &mon,
                Some((bottom_bar, crate::bar::BarPosition::Bottom)),
                empty.iter(),
                1920,
                1080
            ),
            Rect::new(0, 0, 1920, 1052)
        );
    }
}
