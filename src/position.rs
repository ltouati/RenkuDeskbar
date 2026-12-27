// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Native 6-position RenkuOS / Haiku Deskbar layout geometry and perpendicular
//! popover anchoring (`Top`, `Bottom`, `LeftTop`, `RightTop`, `LeftBottom`,
//! `RightBottom`), plus atomic settings persistence.

#![forbid(unsafe_code)]

use renku_kit::{atomic_write_private, read_bounded_file_nofollow, user_home_dir};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const MAX_SETTINGS_JSON_BYTES: usize = 64 * 1024;

/// Horizontal Concept B bar height in logical pixels.
pub const HORIZONTAL_BAR_HEIGHT: f32 = 44.0;
/// Vertical frosted Deskbar width in logical pixels (accommodates 4-column
/// pinned grid + readable running app rows + compact status tray).
pub const VERTICAL_BAR_WIDTH: f32 = 188.0;
/// Minimum vertical Deskbar height (header + status tray + single pinned row).
pub const VERTICAL_MIN_HEIGHT: f32 = 152.0;
/// Gap between Deskbar edge and floating popovers (Window Preview / Menus).
pub const POPOVER_GAP: f32 = 8.0;
/// Screen edge margin when clamping popovers.
pub const SCREEN_MARGIN: f32 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum DeskbarPosition {
    /// Full-width horizontal bar along the top edge (`B_DESKBAR_TOP = 0`).
    Top,
    /// Full-width horizontal bar along the bottom edge (`B_DESKBAR_BOTTOM = 1`).
    #[default]
    Bottom,
    /// Vertical rail anchored top-left (`B_DESKBAR_LEFT_TOP = 2`).
    LeftTop,
    /// Vertical rail anchored top-right (`B_DESKBAR_RIGHT_TOP = 3`).
    RightTop,
    /// Vertical rail anchored bottom-left (`B_DESKBAR_LEFT_BOTTOM = 4`).
    LeftBottom,
    /// Vertical rail anchored bottom-right (`B_DESKBAR_RIGHT_BOTTOM = 5`).
    RightBottom,
}

impl DeskbarPosition {
    pub const ALL: [Self; 6] = [
        Self::Bottom,
        Self::Top,
        Self::RightTop,
        Self::LeftTop,
        Self::RightBottom,
        Self::LeftBottom,
    ];

    pub fn is_horizontal(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }

    pub fn is_vertical(self) -> bool {
        !self.is_horizontal()
    }

    pub fn is_top(self) -> bool {
        matches!(self, Self::Top | Self::LeftTop | Self::RightTop)
    }

    pub fn is_left(self) -> bool {
        matches!(self, Self::LeftTop | Self::LeftBottom)
    }

    pub fn is_right(self) -> bool {
        matches!(self, Self::RightTop | Self::RightBottom)
    }

    pub fn to_haiku_location(self) -> i32 {
        match self {
            Self::Top => 0,
            Self::Bottom => 1,
            Self::LeftTop => 2,
            Self::RightTop => 3,
            Self::LeftBottom => 4,
            Self::RightBottom => 5,
        }
    }

    pub fn from_haiku_location(code: i32) -> Option<Self> {
        match code {
            0 => Some(Self::Top),
            1 => Some(Self::Bottom),
            2 => Some(Self::LeftTop),
            3 => Some(Self::RightTop),
            4 => Some(Self::LeftBottom),
            5 => Some(Self::RightBottom),
            _ => None,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "top" => Some(Self::Top),
            "bottom" => Some(Self::Bottom),
            "left-top" | "top-left" | "left" => Some(Self::LeftTop),
            "right-top" | "top-right" | "right" => Some(Self::RightTop),
            "left-bottom" | "bottom-left" => Some(Self::LeftBottom),
            "right-bottom" | "bottom-right" => Some(Self::RightBottom),
            _ => None,
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Top => "Top",
            Self::Bottom => "Bottom",
            Self::LeftTop => "Top Left",
            Self::RightTop => "Top Right",
            Self::LeftBottom => "Bottom Left",
            Self::RightBottom => "Bottom Right",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl ScreenRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn center_x(self) -> f32 {
        self.x + self.w * 0.5
    }

    pub fn center_y(self) -> f32 {
        self.y + self.h * 0.5
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeskbarSettings {
    #[serde(default)]
    pub position: DeskbarPosition,
    #[serde(default = "default_true")]
    pub expanded: bool,
    #[serde(default = "default_true")]
    pub always_on_top: bool,
    #[serde(default)]
    pub auto_raise: bool,
    #[serde(default)]
    pub auto_hide: bool,
    #[serde(default = "default_true")]
    pub show_window_previews: bool,
    #[serde(default = "default_true")]
    pub show_date: bool,
    #[serde(default)]
    pub show_seconds: bool,
}

fn default_true() -> bool {
    true
}

impl Default for DeskbarSettings {
    fn default() -> Self {
        Self {
            position: DeskbarPosition::Bottom,
            expanded: true,
            always_on_top: true,
            auto_raise: false,
            auto_hide: false,
            show_window_previews: true,
            show_date: true,
            show_seconds: false,
        }
    }
}

impl DeskbarSettings {
    pub fn default_path() -> PathBuf {
        user_home_dir("/boot/home").join("config/settings/RenkuDeskbar/settings.json")
    }

    pub fn load(path: &Path) -> Self {
        read_bounded_file_nofollow(path, MAX_SETTINGS_JSON_BYTES)
            .ok()
            .and_then(|raw| serde_json::from_str::<Self>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        atomic_write_private(path, json.as_bytes())
    }
}

/// Computes the exact screen-coordinate frame of the Deskbar for any of the 6
/// native RenkuOS `deskbar_location` positions.
///
/// - Horizontal (`Top`, `Bottom`): spans the full screen width at `44px` height.
/// - Vertical (`LeftTop`, `RightTop`, `LeftBottom`, `RightBottom`): `188px` wide;
///   when `expanded == true`, fits cleanly to the active app/pin content height
///   (up to full screen height); when `expanded == false`, stays compact.
pub fn compute_bar_rect(
    screen: ScreenRect,
    position: DeskbarPosition,
    expanded: bool,
    pinned_count: usize,
    running_count: usize,
) -> ScreenRect {
    compute_bar_rect_with_tray_height(
        screen,
        position,
        expanded,
        pinned_count,
        running_count,
        crate::replicants::VERTICAL_ROW_HEIGHT,
    )
}

/// Computes the Deskbar screen rectangle while accounting for the live height
/// of the multi-row native replicant tray in vertical positions.
fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

pub fn compute_bar_rect_with_tray_height(
    screen: ScreenRect,
    position: DeskbarPosition,
    expanded: bool,
    pinned_count: usize,
    running_count: usize,
    vertical_tray_content_h: f32,
) -> ScreenRect {
    let sx = finite_or(screen.x, 0.0);
    let sy = finite_or(screen.y, 0.0);
    let sw = finite_or(screen.w, 1280.0).max(640.0);
    let sh = finite_or(screen.h, 800.0).max(400.0);
    let tray_h = finite_or(vertical_tray_content_h, 0.0).clamp(0.0, sh);
    match position {
        DeskbarPosition::Top => ScreenRect::new(sx, sy, sw, HORIZONTAL_BAR_HEIGHT),
        DeskbarPosition::Bottom => ScreenRect::new(
            sx,
            sy + (sh - HORIZONTAL_BAR_HEIGHT).max(0.0),
            sw,
            HORIZONTAL_BAR_HEIGHT,
        ),
        DeskbarPosition::LeftTop
        | DeskbarPosition::RightTop
        | DeskbarPosition::LeftBottom
        | DeskbarPosition::RightBottom => {
            let w = VERTICAL_BAR_WIDTH.min(sw * 0.35);
            let status_h = crate::replicants::vertical_status_tray_height(tray_h);
            let h = if expanded {
                // Snug fit: header (40) + status tray (clock + replicants) + pinned grid + optional running rows
                let pin_rows = pinned_count.div_ceil(4).max(1) as f32;
                let pins_h = pin_rows * 38.0 + (pin_rows - 1.0) * 4.0 + 16.0;
                let run_h = if running_count > 0 {
                    let r = running_count as f32;
                    1.0 + r * 30.0 + (r - 1.0) * 3.0 + 10.0
                } else {
                    0.0
                };
                let desired = crate::replicants::VERTICAL_HEADER_HEIGHT + status_h + pins_h + run_h;
                desired.clamp(VERTICAL_MIN_HEIGHT, sh)
            } else {
                // Compact corner mode: header + tray + single row of pinned icons
                let desired: f32 = crate::replicants::VERTICAL_HEADER_HEIGHT + status_h + 58.0;
                desired.clamp(140.0, sh)
            };
            let x = if position.is_left() {
                sx
            } else {
                sx + (sw - w).max(0.0)
            };
            let y = if position.is_top() {
                sy
            } else {
                sy + (sh - h).max(0.0)
            };
            ScreenRect::new(x, y, w, h)
        }
    }
}

/// Computes the screen-coordinate rectangle for a floating popover (Window
/// Preview, RenkuOS Menu, or Context Menu) anchored perpendicular to the
/// Deskbar's active edge and clamped strictly inside `screen`.
///
/// `anchor_local` is the triggering button/icon rectangle in Deskbar-local coordinates.
pub fn compute_popover_rect(
    screen: ScreenRect,
    bar_rect: ScreenRect,
    position: DeskbarPosition,
    anchor_local: ScreenRect,
    popover_w: f32,
    popover_h: f32,
) -> ScreenRect {
    let sx = finite_or(screen.x, 0.0);
    let sy = finite_or(screen.y, 0.0);
    let sw = finite_or(screen.w, 1280.0).max(320.0);
    let sh = finite_or(screen.h, 800.0).max(240.0);
    let pw = finite_or(popover_w, 240.0).clamp(120.0, (sw - SCREEN_MARGIN * 2.0).max(120.0));
    let ph = finite_or(popover_h, 160.0).clamp(60.0, (sh - SCREEN_MARGIN * 2.0).max(60.0));
    let anchor_screen = ScreenRect::new(
        finite_or(bar_rect.x, sx) + finite_or(anchor_local.x, 0.0),
        finite_or(bar_rect.y, sy) + finite_or(anchor_local.y, 0.0),
        finite_or(anchor_local.w, 32.0).max(0.0),
        finite_or(anchor_local.h, 32.0).max(0.0),
    );

    let (raw_x, raw_y) = match position {
        DeskbarPosition::Bottom => (
            anchor_screen.center_x() - pw * 0.5,
            finite_or(bar_rect.y, sy) - POPOVER_GAP - ph,
        ),
        DeskbarPosition::Top => (
            anchor_screen.center_x() - pw * 0.5,
            finite_or(bar_rect.bottom(), sy + HORIZONTAL_BAR_HEIGHT) + POPOVER_GAP,
        ),
        DeskbarPosition::LeftTop | DeskbarPosition::LeftBottom => (
            finite_or(bar_rect.right(), sx + VERTICAL_BAR_WIDTH) + POPOVER_GAP,
            anchor_screen.center_y() - ph * 0.5,
        ),
        DeskbarPosition::RightTop | DeskbarPosition::RightBottom => (
            finite_or(bar_rect.x, sx + sw - VERTICAL_BAR_WIDTH) - POPOVER_GAP - pw,
            anchor_screen.center_y() - ph * 0.5,
        ),
    };

    let min_x = sx + SCREEN_MARGIN;
    let max_x = (sx + sw - SCREEN_MARGIN - pw).max(min_x);
    let min_y = sy + SCREEN_MARGIN;
    let max_y = (sy + sh - SCREEN_MARGIN - ph).max(min_y);

    ScreenRect::new(
        raw_x.clamp(min_x, max_x),
        raw_y.clamp(min_y, max_y),
        pw,
        ph,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: ScreenRect = ScreenRect::new(0.0, 0.0, 1920.0, 1080.0);

    #[test]
    fn all_six_haiku_positions_roundtrip_location_codes_and_names() {
        for pos in DeskbarPosition::ALL {
            let code = pos.to_haiku_location();
            assert_eq!(DeskbarPosition::from_haiku_location(code), Some(pos));
        }
        assert_eq!(DeskbarPosition::from_haiku_location(99), None);
        assert_eq!(DeskbarPosition::parse("bottom"), Some(DeskbarPosition::Bottom));
        assert_eq!(DeskbarPosition::parse("top"), Some(DeskbarPosition::Top));
        assert_eq!(DeskbarPosition::parse("right-top"), Some(DeskbarPosition::RightTop));
        assert_eq!(DeskbarPosition::parse("top_left"), Some(DeskbarPosition::LeftTop));
        assert_eq!(DeskbarPosition::parse("bottom-right"), Some(DeskbarPosition::RightBottom));
        assert_eq!(DeskbarPosition::parse("left-bottom"), Some(DeskbarPosition::LeftBottom));
        assert_eq!(DeskbarPosition::parse("dock"), None);
    }

    #[test]
    fn computes_exact_bar_frames_for_all_six_screen_positions() {
        let top = compute_bar_rect(SCREEN, DeskbarPosition::Top, true, 6, 3);
        assert_eq!(top, ScreenRect::new(0.0, 0.0, 1920.0, HORIZONTAL_BAR_HEIGHT));

        let bottom = compute_bar_rect(SCREEN, DeskbarPosition::Bottom, true, 6, 3);
        assert_eq!(
            bottom,
            ScreenRect::new(0.0, 1080.0 - HORIZONTAL_BAR_HEIGHT, 1920.0, HORIZONTAL_BAR_HEIGHT)
        );

        let lt = compute_bar_rect(SCREEN, DeskbarPosition::LeftTop, true, 6, 3);
        assert_eq!(lt.x, 0.0);
        assert_eq!(lt.y, 0.0);
        assert_eq!(lt.w, VERTICAL_BAR_WIDTH);
        assert!(lt.h >= VERTICAL_MIN_HEIGHT && lt.h <= 1080.0);

        let rt = compute_bar_rect(SCREEN, DeskbarPosition::RightTop, true, 6, 3);
        assert_eq!(rt.right(), 1920.0);
        assert_eq!(rt.y, 0.0);
        assert_eq!(rt.w, VERTICAL_BAR_WIDTH);

        let lb = compute_bar_rect(SCREEN, DeskbarPosition::LeftBottom, true, 6, 3);
        assert_eq!(lb.x, 0.0);
        assert_eq!(lb.bottom(), 1080.0);

        let rb = compute_bar_rect(SCREEN, DeskbarPosition::RightBottom, true, 6, 3);
        assert_eq!(rb.right(), 1920.0);
        assert_eq!(rb.bottom(), 1080.0);
    }

    #[test]
    fn vertical_rail_fits_snugly_without_empty_stub_when_no_unpinned_apps() {
        let snug = compute_bar_rect(SCREEN, DeskbarPosition::RightTop, true, 6, 0);
        assert!(
            snug.h <= 204.0,
            "expected snug height <= 204px for 2 pin rows and 0 unpinned apps, got {}",
            snug.h
        );
        let with_apps = compute_bar_rect(SCREEN, DeskbarPosition::RightTop, true, 6, 2);
        assert!(with_apps.h >= snug.h + 68.0 && with_apps.h <= snug.h + 88.0);
    }

    #[test]
    fn vertical_rail_expands_for_multi_row_replicant_trays() {
        let one_row = compute_bar_rect_with_tray_height(
            SCREEN,
            DeskbarPosition::RightTop,
            true,
            6,
            0,
            24.0,
        );
        let two_rows = compute_bar_rect_with_tray_height(
            SCREEN,
            DeskbarPosition::RightTop,
            true,
            6,
            0,
            52.0,
        );
        let empty_tray = compute_bar_rect_with_tray_height(
            SCREEN,
            DeskbarPosition::RightTop,
            true,
            6,
            0,
            0.0,
        );
        assert!((two_rows.h - one_row.h - 28.0).abs() < 0.01);
        assert!(empty_tray.h < one_row.h);
    }

    #[test]
    fn popovers_anchor_perpendicularly_and_clamp_inside_screen_for_every_edge() {
        // Bottom -> popover opens above bar
        let bar_b = compute_bar_rect(SCREEN, DeskbarPosition::Bottom, true, 6, 2);
        let pop_b = compute_popover_rect(
            SCREEN,
            bar_b,
            DeskbarPosition::Bottom,
            ScreenRect::new(400.0, 4.0, 36.0, 36.0),
            440.0,
            210.0,
        );
        assert!((pop_b.bottom() - (bar_b.y - POPOVER_GAP)).abs() < 0.01);
        assert!((pop_b.center_x() - 418.0).abs() < 0.01);

        // Top -> popover opens below bar, clamped left edge when anchor is at x=0
        let bar_t = compute_bar_rect(SCREEN, DeskbarPosition::Top, true, 6, 2);
        let pop_t = compute_popover_rect(
            SCREEN,
            bar_t,
            DeskbarPosition::Top,
            ScreenRect::new(4.0, 4.0, 80.0, 36.0),
            300.0,
            400.0,
        );
        assert!((pop_t.y - (bar_t.bottom() + POPOVER_GAP)).abs() < 0.01);
        assert!(pop_t.x >= SCREEN_MARGIN);

        // RightTop -> popover opens to the LEFT of the right rail
        let bar_rt = compute_bar_rect(SCREEN, DeskbarPosition::RightTop, true, 6, 4);
        let pop_rt = compute_popover_rect(
            SCREEN,
            bar_rt,
            DeskbarPosition::RightTop,
            ScreenRect::new(10.0, 140.0, 168.0, 34.0),
            440.0,
            200.0,
        );
        assert!((pop_rt.right() - (bar_rt.x - POPOVER_GAP)).abs() < 0.01);
        assert!(pop_rt.y >= SCREEN_MARGIN && pop_rt.bottom() <= 1080.0 - SCREEN_MARGIN);

        // LeftBottom -> popover opens to the RIGHT of the left rail and stays above bottom edge
        let bar_lb = compute_bar_rect(SCREEN, DeskbarPosition::LeftBottom, true, 6, 4);
        let pop_lb = compute_popover_rect(
            SCREEN,
            bar_lb,
            DeskbarPosition::LeftBottom,
            ScreenRect::new(10.0, bar_lb.h - 40.0, 168.0, 34.0),
            440.0,
            220.0,
        );
        assert!((pop_lb.x - (bar_lb.right() + POPOVER_GAP)).abs() < 0.01);
        assert!(pop_lb.bottom() <= 1080.0 - SCREEN_MARGIN);
    }

    #[test]
    fn settings_persist_and_reload_cleanly() {
        let dir = std::env::temp_dir().join(format!("renku_deskbar_set_{}", std::process::id()));
        let path = dir.join("settings.json");
        let orig = DeskbarSettings {
            position: DeskbarPosition::RightTop,
            expanded: true,
            always_on_top: false,
            auto_raise: true,
            auto_hide: false,
            show_window_previews: true,
            show_date: true,
            show_seconds: true,
        };
        orig.save(&path).expect("save succeeds");
        let loaded = DeskbarSettings::load(&path);
        assert_eq!(loaded, orig);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
