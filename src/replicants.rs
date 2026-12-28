// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Pure-Rust layout geometry for the native Haiku Deskbar `BShelf` replicant
//! tray (`"Status"` view) across all 6 RenkuOS screen positions.

#![forbid(unsafe_code)]

use crate::position::{DeskbarPosition, ScreenRect};

/// Maximum single-replicant width advertised via `BDeskbar::MaxItemWidth()`.
pub const MAX_REPLICANT_WIDTH: f32 = 129.0;
/// Maximum single-replicant height advertised via `BDeskbar::MaxItemHeight()`.
pub const MAX_REPLICANT_HEIGHT: f32 = 20.0;
/// Height of the native `"Status"` replicant strip inside the 44px horizontal bar.
pub const HORIZONTAL_TRAY_HEIGHT: f32 = 26.0;
/// Horizontal spacing between adjacent replicants in single-row mode.
pub const HORIZONTAL_ITEM_GAP: f32 = 6.0;
/// Left/right inner padding inside the horizontal `"Status"` view.
pub const HORIZONTAL_TRAY_PAD_X: f32 = 4.0;
/// Row height for wrapped replicants inside the 188px vertical rail.
pub const VERTICAL_ROW_HEIGHT: f32 = 24.0;
/// Horizontal gap between replicants in vertical multi-row mode.
pub const VERTICAL_ITEM_GAP: f32 = 6.0;
/// Vertical gap between wrapped rows in vertical mode.
pub const VERTICAL_ROW_GAP: f32 = 4.0;
/// Left/right inner padding inside the vertical `"Status"` view.
pub const VERTICAL_TRAY_PAD_X: f32 = 2.0;
/// Outer horizontal bar padding matching `px(8.0)` in `render_horizontal`.
pub const BAR_EDGE_PAD_X: f32 = 8.0;
/// Gap + 1px divider + gap separating the horizontal replicant strip from the clock.
pub const TRAY_TO_CLOCK_GAP: f32 = 13.0;
/// Minimum horizontal space preserved on the left for RenkuOS menu, Spotlight,
/// Mission Control, and at least one app icon.
pub const HORIZONTAL_LEFT_MIN_RESERVE: f32 = 260.0;
/// Vertical rail header height (`h(px(40.0))`).
pub const VERTICAL_HEADER_HEIGHT: f32 = 40.0;
/// Vertical rail clock/date row height.
pub const VERTICAL_CLOCK_ROW_HEIGHT: f32 = 20.0;
/// Vertical padding inside `status_tray` (`py(px(6.0))`).
pub const VERTICAL_STATUS_PADDING_Y: f32 = 6.0;
/// Gap between the replicant grid and the clock row inside vertical `status_tray`.
pub const VERTICAL_STATUS_GAP_Y: f32 = 5.0;

/// Failsafe auto-restore timeout (ms) if a workspace-slide caller hides
/// Deskbar and exits unexpectedly without restoring it.
pub const SLIDE_HIDE_WATCHDOG_MS: u64 = 2_500;

/// Live content dimensions reported by the native Haiku `RenkuReplicantTray`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ReplicantTrayMetrics {
    pub count: u32,
    pub content_w: f32,
    pub content_h: f32,
}

/// Pure-Rust watchdog tracking temporary hidden state during workspace slides
/// so Deskbar is guaranteed to restore itself even if a slide caller crashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SlideHideWatchdog {
    hidden_since_ms: Option<u64>,
}

impl SlideHideWatchdog {
    pub fn is_hidden(&self) -> bool {
        self.hidden_since_ms.is_some()
    }

    pub fn set_hidden(&mut self, hidden: bool, now_ms: u64) {
        self.hidden_since_ms = if hidden { Some(now_ms) } else { None };
    }

    pub fn should_auto_restore(&self, now_ms: u64) -> bool {
        self.hidden_since_ms
            .is_some_and(|since| now_ms.saturating_sub(since) >= SLIDE_HIDE_WATCHDOG_MS)
    }
}

/// Deterministic width of the right-aligned horizontal clock/date box at 1x (`12 px`).
pub fn clock_box_width(show_date: bool, show_seconds: bool) -> f32 {
    clock_box_width_scaled(show_date, show_seconds, 12.0)
}

/// Deterministic width of the right-aligned horizontal clock/date box scaled to
/// the live system font size so clock & date labels never clip on HiDPI displays.
pub fn clock_box_width_scaled(show_date: bool, show_seconds: bool, font_size: f32) -> f32 {
    let fs = if font_size.is_finite() {
        font_size.clamp(10.0, 24.0)
    } else {
        12.0
    };
    let scale = (fs / 12.0).max(1.0);
    let base = if show_seconds {
        88.0
    } else if show_date {
        84.0
    } else {
        56.0
    };
    (base * scale).round()
}

/// Exact height of the vertical `status_tray` section (including 1px top/bottom
/// borders, vertical padding, optional replicant area, gap, and clock row).
pub fn vertical_status_tray_height(content_h: f32) -> f32 {
    let base = 1.0 + VERTICAL_STATUS_PADDING_Y + VERTICAL_CLOCK_ROW_HEIGHT + VERTICAL_STATUS_PADDING_Y + 1.0;
    if content_h <= 0.0 {
        base
    } else {
        base + content_h.ceil() + VERTICAL_STATUS_GAP_Y
    }
}

/// Computes the exact window-local frame for the native `"Status"` replicant
/// `BView` in horizontal modes (`Top`, `Bottom`). Returns `None` when empty.
pub fn compute_tray_frame_horizontal(
    bar_w: f32,
    bar_h: f32,
    clock_w: f32,
    content_w: f32,
) -> Option<ScreenRect> {
    if content_w <= 0.0 {
        return None;
    }
    let right_edge = bar_w - BAR_EDGE_PAD_X - clock_w - TRAY_TO_CLOCK_GAP;
    let max_w = (right_edge - HORIZONTAL_LEFT_MIN_RESERVE).max(0.0);
    let w = content_w.ceil().min(max_w);
    if w < 1.0 {
        return None;
    }
    let h = HORIZONTAL_TRAY_HEIGHT.min((bar_h - 4.0).max(1.0));
    let x = (right_edge - w).floor();
    let y = ((bar_h - h) * 0.5).floor().max(1.0);
    Some(ScreenRect::new(x, y, w, h))
}

/// Computes the exact window-local frame for the native `"Status"` replicant
/// `BView` in vertical modes (`LeftTop`, `RightTop`, `LeftBottom`, `RightBottom`).
/// Returns `None` when empty.
pub fn compute_tray_frame_vertical(
    bar_w: f32,
    bar_h: f32,
    position: DeskbarPosition,
    content_h: f32,
) -> Option<ScreenRect> {
    if content_h <= 0.0 {
        return None;
    }
    // Leave 10px inner padding on both sides plus 1px clearance for the inner rail border.
    let x = if position.is_right() { 11.0 } else { 10.0 };
    let w = (bar_w - 21.0).max(1.0);
    let max_h = (bar_h - VERTICAL_HEADER_HEIGHT - 44.0).max(VERTICAL_ROW_HEIGHT);
    let h = content_h.ceil().min(max_h);
    let y = if position.is_top() {
        VERTICAL_HEADER_HEIGHT + 1.0 + VERTICAL_STATUS_PADDING_Y
    } else {
        let status_h = vertical_status_tray_height(h);
        (bar_h - VERTICAL_HEADER_HEIGHT - status_h + 1.0 + VERTICAL_STATUS_PADDING_Y).max(2.0)
    };
    Some(ScreenRect::new(x, y.floor(), w, h))
}

/// Computes per-replicant local `(x, y)` origins plus overall `(content_w, content_h)`,
/// mirroring the C++ `RenkuReplicantTray::RealignReplicants()` algorithm.
pub fn flow_replicants(
    sizes: &[(f32, f32)],
    max_row_width: f32,
    item_gap: f32,
    row_height: f32,
    row_gap: f32,
    pad_x: f32,
    wrap: bool,
) -> (Vec<(f32, f32)>, f32, f32) {
    if sizes.is_empty() {
        return (Vec::new(), 0.0, 0.0);
    }
    let mut positions = Vec::with_capacity(sizes.len());
    let mut cursor_x = pad_x;
    let mut row_idx = 0usize;
    let mut max_used_w = 0.0f32;
    let effective_row_h = row_height.max(1.0);

    for &(raw_w, raw_h) in sizes {
        let rw = raw_w.max(1.0);
        let rh = raw_h.max(1.0);
        if wrap && cursor_x > pad_x && cursor_x + rw + pad_x > max_row_width {
            row_idx += 1;
            cursor_x = pad_x;
        }
        let row_y = (row_idx as f32) * (effective_row_h + row_gap);
        let y = row_y + ((effective_row_h - rh) * 0.5).max(0.0).floor();
        positions.push((cursor_x.floor(), y));
        max_used_w = max_used_w.max(cursor_x + rw + pad_x);
        cursor_x += rw + item_gap;
    }

    let total_h =
        ((row_idx + 1) as f32) * effective_row_h + (row_idx as f32) * row_gap;
    (positions, max_used_w.ceil(), total_h.ceil())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_box_width_grows_for_date_and_seconds() {
        let plain = clock_box_width(false, false);
        let with_date = clock_box_width(true, false);
        let with_secs = clock_box_width(true, true);
        assert!(plain >= 50.0 && plain < with_date);
        assert!(with_date >= 74.0 && with_date <= with_secs);
        assert!(with_secs >= 80.0);
    }

    #[test]
    fn horizontal_tray_frame_aligns_left_of_clock_and_clamps_narrow_bars() {
        assert_eq!(compute_tray_frame_horizontal(1920.0, 44.0, 78.0, 0.0), None);

        let clock_w = clock_box_width(true, false);
        let frame = compute_tray_frame_horizontal(1920.0, 44.0, clock_w, 160.0)
            .expect("non-empty tray produces frame");
        assert_eq!(frame.w, 160.0);
        assert_eq!(frame.h, HORIZONTAL_TRAY_HEIGHT);
        assert_eq!(frame.y, 9.0);
        assert!(
            (frame.right() - (1920.0 - BAR_EDGE_PAD_X - clock_w - TRAY_TO_CLOCK_GAP)).abs()
                < 0.01
        );

        // Extremely wide replicants clamp without colliding with left cluster
        let clamped = compute_tray_frame_horizontal(640.0, 44.0, clock_w, 900.0)
            .expect("clamped frame still visible");
        assert!(clamped.x >= HORIZONTAL_LEFT_MIN_RESERVE - 0.5);
        assert!(
            (clamped.right() - (640.0 - BAR_EDGE_PAD_X - clock_w - TRAY_TO_CLOCK_GAP)).abs()
                < 0.01
        );
    }

    #[test]
    fn vertical_tray_frame_respects_border_side_and_top_vs_bottom_anchor() {
        assert_eq!(
            compute_tray_frame_vertical(188.0, 220.0, DeskbarPosition::RightTop, 0.0),
            None
        );

        let rt = compute_tray_frame_vertical(188.0, 220.0, DeskbarPosition::RightTop, 24.0)
            .expect("RightTop frame");
        assert_eq!(rt.x, 11.0); // clears 1px left border + 10px padding
        assert_eq!(rt.w, 167.0);
        assert_eq!(rt.y, 47.0); // 40 header + 1 border + 6 padding
        assert_eq!(rt.h, 24.0);

        let lt = compute_tray_frame_vertical(188.0, 220.0, DeskbarPosition::LeftTop, 52.0)
            .expect("LeftTop 2-row frame");
        assert_eq!(lt.x, 10.0);
        assert_eq!(lt.w, 167.0);
        assert_eq!(lt.y, 47.0);
        assert_eq!(lt.h, 52.0);

        let rb = compute_tray_frame_vertical(188.0, 240.0, DeskbarPosition::RightBottom, 52.0)
            .expect("RightBottom 2-row frame");
        let status_h = vertical_status_tray_height(52.0);
        assert_eq!(status_h, 91.0);
        assert_eq!(rb.y, 240.0 - 40.0 - status_h + 7.0);
        assert_eq!(rb.h, 52.0);
    }

    #[test]
    fn flow_replicants_lays_out_single_row_and_wraps_cleanly_in_vertical_mode() {
        let (empty_pos, ew, eh) = flow_replicants(&[], 167.0, 6.0, 24.0, 4.0, 2.0, true);
        assert!(empty_pos.is_empty());
        assert_eq!((ew, eh), (0.0, 0.0));

        // 5 typical Haiku replicants in horizontal single-row mode
        let items = [
            (28.0, 20.0), // ProcessController
            (16.0, 16.0), // desklink
            (20.0, 20.0), // NetworkStatus
            (20.0, 20.0), // HaikuRemoteDesktop
            (45.0, 20.0), // RenkuShellTray
        ];
        let (h_pos, hw, hh) = flow_replicants(
            &items,
            1000.0,
            HORIZONTAL_ITEM_GAP,
            HORIZONTAL_TRAY_HEIGHT,
            0.0,
            HORIZONTAL_TRAY_PAD_X,
            false,
        );
        assert_eq!(h_pos.len(), 5);
        assert_eq!(h_pos[0], (4.0, 3.0)); // vertically centered in 26px
        assert_eq!(h_pos[1], (38.0, 5.0)); // 16px centered in 26px -> y=5
        assert_eq!(hh, HORIZONTAL_TRAY_HEIGHT);
        assert_eq!(hw, 4.0 + 28.0 + 6.0 + 16.0 + 6.0 + 20.0 + 6.0 + 20.0 + 6.0 + 45.0 + 4.0);

        // Same 5 replicants plus one wide item in 167px vertical rail -> wraps to 2 rows
        let v_items = [
            (28.0, 20.0),
            (16.0, 16.0),
            (20.0, 20.0),
            (20.0, 20.0),
            (45.0, 20.0),
            (48.0, 20.0), // pushes past 167px -> wraps onto row 2
        ];
        let (v_pos, vw, vh) = flow_replicants(
            &v_items,
            167.0,
            VERTICAL_ITEM_GAP,
            VERTICAL_ROW_HEIGHT,
            VERTICAL_ROW_GAP,
            VERTICAL_TRAY_PAD_X,
            true,
        );
        assert_eq!(v_pos.len(), 6);
        assert!(vw <= 167.0);
        assert_eq!(vh, VERTICAL_ROW_HEIGHT * 2.0 + VERTICAL_ROW_GAP);
        // First 5 fit on row 0, 6th wraps to row 1 at y = 28 + 2 = 30
        assert_eq!(v_pos[5].0, VERTICAL_TRAY_PAD_X);
        assert_eq!(v_pos[5].1, VERTICAL_ROW_HEIGHT + VERTICAL_ROW_GAP + 2.0);
    }

    #[test]
    fn screen_resolution_change_reanchors_bar_and_replicant_tray_without_floating() {
        use crate::position::compute_bar_rect_with_tray_height;

        let s_2048 = ScreenRect::new(0.0, 0.0, 2048.0, 1280.0);
        let s_2880 = ScreenRect::new(0.0, 0.0, 2880.0, 1800.0);
        let clock_w = clock_box_width(true, false);

        let bar_a = compute_bar_rect_with_tray_height(s_2048, DeskbarPosition::Bottom, true, 6, 0, 0.0);
        let bar_b = compute_bar_rect_with_tray_height(s_2880, DeskbarPosition::Bottom, true, 6, 0, 0.0);
        assert_eq!(bar_a, ScreenRect::new(0.0, 1236.0, 2048.0, 44.0));
        assert_eq!(bar_b, ScreenRect::new(0.0, 1756.0, 2880.0, 44.0));

        let tray_b = compute_tray_frame_horizontal(bar_b.w, bar_b.h, clock_w, 187.0)
            .expect("horizontal tray on 2880x1800");
        assert!(
            (tray_b.right() - (2880.0 - BAR_EDGE_PAD_X - clock_w - TRAY_TO_CLOCK_GAP)).abs() < 0.01
        );

        let rt_b = compute_bar_rect_with_tray_height(s_2880, DeskbarPosition::RightTop, true, 6, 0, 52.0);
        assert_eq!(rt_b.right(), 2880.0);
        assert_eq!(rt_b.y, 0.0);

        let lb_b = compute_bar_rect_with_tray_height(s_2880, DeskbarPosition::LeftBottom, true, 6, 0, 52.0);
        assert_eq!(lb_b.x, 0.0);
        assert_eq!(lb_b.bottom(), 1800.0);
    }

    #[test]
    fn slide_hide_watchdog_auto_restores_deskbar_after_timeout() {
        let mut wd = SlideHideWatchdog::default();
        assert!(!wd.is_hidden());

        wd.set_hidden(true, 1_000);
        assert!(wd.is_hidden());
        assert!(!wd.should_auto_restore(2_000));
        assert!(wd.should_auto_restore(1_000 + SLIDE_HIDE_WATCHDOG_MS));

        wd.set_hidden(false, 2_500);
        assert!(!wd.is_hidden());
        assert!(!wd.should_auto_restore(10_000));
    }
}
