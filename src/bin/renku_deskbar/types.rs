// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Shared UI types, color palettes, window flag presets, and bounded GPU icon
//! cache for `RenkuDeskbar`.

use gpui::{IntoElement, ParentElement, RenderImage, SharedString, Styled, div, px, rgb};
use gpui_renku::WindowFlags;
use image::{Frame, RgbaImage};
use renku_deskbar::bridge::TeamWindowInfo;
use renku_deskbar::menu::{MenuSection, MenuSlideDirection};
use renku_deskbar::position::ScreenRect;
use renku_deskbar::preview::PreviewAnchor;
use smallvec::smallvec;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;

pub const HAIKU_GOLD_HEX: u32 = 0xFFCB00;
pub const RENKU_BLUE_HEX: u32 = 0x336698;
pub const RUBY_BADGE_HEX: u32 = 0xE5534B;
pub const DRAG_THRESHOLD_PX: f32 = 10.0;
pub const MENU_PANE_WIDTH: f32 = 358.0;
pub const VISIBLE_MENU_ROOT_ROWS: usize = 11;
pub const VISIBLE_MENU_FOLDER_ROWS: usize = 10;
pub const MAX_APP_ICON_CACHE: usize = 256;

#[derive(Clone, Copy)]
pub struct Palette {
    pub bar_bg: u32,
    pub bar_border: u32,
    pub divider: u32,
    pub text: u32,
    pub subtext: u32,
    pub dim_icon: u32,
    pub btn_hover_rgba: u32,
    pub btn_active_rgba: u32,
    pub pill_bg_rgba: u32,
    pub pill_border_rgba: u32,
    pub popover_bg: u32,
    pub popover_border: u32,
    pub card_bg: u32,
    pub card_border: u32,
    pub card_tab_inactive_bg: u32,
    pub card_tab_inactive_fg: u32,
    pub footer_sep: u32,
    pub pin_badge_fg: u32,
}

impl Palette {
    pub fn for_mode(is_dark: bool) -> Self {
        if is_dark {
            Self {
                bar_bg: 0x1A1F28,
                bar_border: 0x323B49,
                divider: 0x384252,
                text: 0xF2F5FA,
                subtext: 0x9BA8BA,
                dim_icon: 0x566275,
                btn_hover_rgba: rgb_alpha(0xFFFFFF, 0.11),
                btn_active_rgba: rgb_alpha(0xFFFFFF, 0.18),
                pill_bg_rgba: rgb_alpha(0xFFFFFF, 0.08),
                pill_border_rgba: rgb_alpha(0xFFFFFF, 0.16),
                popover_bg: 0x222832,
                popover_border: 0x414C5E,
                card_bg: 0x151921,
                card_border: 0x3A4556,
                card_tab_inactive_bg: 0x303846,
                card_tab_inactive_fg: 0xE6ECF4,
                footer_sep: 0x343E4E,
                pin_badge_fg: 0x7EB4E8,
            }
        } else {
            Self {
                bar_bg: 0xDDE5EF,
                bar_border: 0xB3C2D3,
                divider: 0xB8C5D4,
                text: 0x141A22,
                subtext: 0x4B596A,
                dim_icon: 0x9AA7B8,
                btn_hover_rgba: rgb_alpha(0x162A42, 0.09),
                btn_active_rgba: rgb_alpha(RENKU_BLUE_HEX, 0.16),
                pill_bg_rgba: rgb_alpha(0xFFFFFF, 0.68),
                pill_border_rgba: rgb_alpha(0x7B8FA6, 0.45),
                popover_bg: 0xEEF3F8,
                popover_border: 0xB4C3D4,
                card_bg: 0xFFFFFF,
                card_border: 0xBAC7D6,
                card_tab_inactive_bg: 0xD8E1EB,
                card_tab_inactive_fg: 0x1E2836,
                footer_sep: 0xC6D2DF,
                pin_badge_fg: 0x1F4B7A,
            }
        }
    }
}

pub fn rgb_alpha(color: u32, alpha: f32) -> u32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    (color << 8) | a
}

pub fn deskbar_bar_flags(always_on_top: bool) -> WindowFlags {
    let mut bits = WindowFlags::BORDERLESS.0
        | WindowFlags::DESKBAR.0
        | WindowFlags::AVOID_FOCUS.0
        | WindowFlags::SHADOW.0;
    if always_on_top {
        bits |= WindowFlags::FLOATING.0;
    }
    WindowFlags(bits)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "shell overlay registry includes ControlCenter for programmatic launches and tests"
    )
)]
pub enum ShellApp {
    Spotlight,
    MissionControl,
    ControlCenter,
    NotificationCenter,
}

impl ShellApp {
    pub const fn binary_name(self) -> &'static str {
        match self {
            Self::Spotlight => "RenkuSpotLight",
            Self::MissionControl => "RenkuMissionControl",
            Self::ControlCenter => "RenkuControlCenter",
            Self::NotificationCenter => "RenkuNotificationCenter",
        }
    }

    pub const fn signature(self) -> &'static str {
        match self {
            Self::Spotlight => "application/x-vnd.RenkuOS-Spotlight",
            Self::MissionControl => "application/x-vnd.RenkuOS-MissionControl",
            Self::ControlCenter => "application/x-vnd.RenkuOS-ControlCenter",
            Self::NotificationCenter => "application/x-vnd.RenkuOS-NotificationCenter",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchMode {
    Preview,
    ReplaceExisting,
    ClaimSystem,
}

pub fn resolve_launch_mode(
    replace_flag: bool,
    preview_flag: bool,
    legacy_running: bool,
) -> LaunchMode {
    if preview_flag {
        LaunchMode::Preview
    } else if replace_flag {
        if legacy_running {
            LaunchMode::ReplaceExisting
        } else {
            LaunchMode::ClaimSystem
        }
    } else if legacy_running {
        LaunchMode::Preview
    } else {
        LaunchMode::ClaimSystem
    }
}

pub fn deskbar_popover_flags() -> WindowFlags {
    WindowFlags(
        WindowFlags::BORDERLESS.0
            | WindowFlags::FLOATING.0
            | WindowFlags::ALL_WORKSPACES.0
            | WindowFlags::AVOID_FOCUS.0
            | WindowFlags::SHADOW.0,
    )
}

pub fn bgra_to_render_image(width: u32, height: u32, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    let img = RgbaImage::from_raw(width, height, bgra)?;
    Some(Arc::new(RenderImage::new(smallvec![Frame::new(img)])))
}

/// Renders a crisp rounded initial badge when an application lacks a Tracker HVIF icon
/// (shared across both horizontal and vertical Deskbar modes).
pub fn render_app_fallback_badge(name: &str, dim: f32) -> gpui::AnyElement {
    let ch = name.chars().next().unwrap_or('A').to_ascii_uppercase();
    div()
        .w(px(dim))
        .h(px(dim))
        .rounded(px(5.0))
        .bg(rgb(RENKU_BLUE_HEX))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px((dim * 0.48).max(11.0)))
        .text_color(rgb(0xFFFFFF))
        .child(SharedString::from(ch.to_string()))
        .into_any_element()
}

/// Bounded FIFO cache for loaded app icons (`<= max_entries`), memoizing both
/// hits (`Some(img)`) and negative misses (`None`) so apps without Tracker HVIF
/// icons never trigger repeated 60 FPS FFI/disk lookups (`DB-H1`). Returns any
/// evicted or replaced `Arc<RenderImage>` so callers can drop it from GPU
/// texture atlases via `window.drop_image(...)`.
pub struct BoundedIconCache {
    max_entries: usize,
    map: HashMap<String, Option<Arc<RenderImage>>>,
    order: VecDeque<String>,
}

impl BoundedIconCache {
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// Returns `None` on cache miss, `Some(None)` on cached negative miss, or
    /// `Some(Some(img))` on cached icon hit.
    pub fn get(&self, key: &str) -> Option<Option<Arc<RenderImage>>> {
        self.map.get(key).cloned()
    }

    pub fn insert(
        &mut self,
        key: String,
        value: Option<Arc<RenderImage>>,
    ) -> Option<Arc<RenderImage>> {
        if key.is_empty() {
            return None;
        }
        if let Some(slot) = self.map.get_mut(&key) {
            return std::mem::replace(slot, value);
        }
        let mut evicted = None;
        while self.map.len() >= self.max_entries {
            if let Some(oldest) = self.order.pop_front() {
                if let Some(Some(old)) = self.map.remove(&oldest) {
                    evicted = Some(old);
                }
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, value);
        evicted
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.map.len()
    }
}

#[derive(Clone)]
pub struct PreviewWindowCard {
    pub info: TeamWindowInfo,
    pub thumbnail: Option<Arc<RenderImage>>,
    pub content_hash: u64,
}

#[derive(Clone)]
pub struct PreviewContent {
    pub anchor: PreviewAnchor,
    pub windows: Vec<PreviewWindowCard>,
    pub page: usize,
    pub current_ws: i32,
    pub workspace_count: i32,
}

#[derive(Clone)]
pub struct AppDropTarget {
    pub rect_local: ScreenRect,
    pub path: String,
    pub signature: String,
}

#[derive(Clone)]
pub struct ContextMenuTarget {
    pub signature: String,
    pub path: String,
    pub name: String,
    pub is_pinned: bool,
    pub pinned_index: Option<usize>,
    pub pinned_total: usize,
    pub running: bool,
    pub team_ids: Vec<i32>,
    pub anchor_local: ScreenRect,
}

#[derive(Clone)]
pub enum PopoverMode {
    Hidden,
    WindowPreview(PreviewContent),
    AppTooltip {
        name: String,
        anchor_local: ScreenRect,
    },
    RenkuMenu {
        section: MenuSection,
        anchor_local: ScreenRect,
    },
    AppContext(ContextMenuTarget),
    ClockContext,
    OverflowApps {
        items: Vec<renku_deskbar::pinned::RunningAppEntry>,
        anchor_local: ScreenRect,
    },
}

/// Lightweight prepared menu row containing only visible-slice display fields
/// (never cloning recursive folder child subtrees).
#[derive(Clone)]
pub struct PreparedMenuRow {
    pub name: String,
    pub path: String,
    pub is_folder: bool,
    pub child_count: usize,
    pub icon: Option<Arc<RenderImage>>,
    pub is_pinned: bool,
    pub pinnable: bool,
}

pub struct PreparedMenuPane {
    pub folder_title: Option<String>,
    pub total_entries: usize,
    pub visible_rows: usize,
    pub scroll_offset: usize,
    pub max_scroll: usize,
    pub rows: Vec<PreparedMenuRow>,
}

/// Horizontal folder slide animation holding a pre-rendered outgoing pane
/// inside `Arc<PreparedMenuPane>` so 60 FPS frames perform zero deep menu
/// tree clones.
#[derive(Clone)]
pub struct MenuSlideAnim {
    pub direction: MenuSlideDirection,
    pub started_at: Instant,
    pub outgoing: Arc<PreparedMenuPane>,
    pub frozen_progress: Option<f32>,
}

pub struct MenuPaneLabels {
    pub pin_short: String,
    pub unpin_short: String,
    pub empty_folder: String,
    pub empty_recent: String,
    pub no_results: String,
}

pub fn parse_open_menu_arg(arg: &str) -> Option<(MenuSection, Vec<String>)> {
    if arg == "--open-menu" || arg == "--open-menu=applications" {
        Some((MenuSection::Applications, Vec::new()))
    } else if arg == "--open-menu=recent" {
        Some((MenuSection::Recent, Vec::new()))
    } else if arg == "--open-menu=position" {
        Some((MenuSection::Position, Vec::new()))
    } else if arg == "--open-menu=preferences" {
        Some((MenuSection::Preferences, Vec::new()))
    } else if let Some(rest) = arg.strip_prefix("--open-menu=folder:") {
        let segs: Vec<String> = rest
            .split('/')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        Some((MenuSection::Applications, segs))
    } else {
        None
    }
}

#[derive(Clone)]
pub struct PinDragState {
    pub start_x: f32,
    pub start_y: f32,
    pub active: bool,
    pub over_idx: usize,
    pub path: String,
    pub signature: String,
    pub display_name: String,
    pub team_ids: Vec<i32>,
    pub anchor_local: ScreenRect,
}
