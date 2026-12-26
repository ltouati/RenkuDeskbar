// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! RenkuOS Modern Deskbar (`RenkuDeskbar`):
//! - Concept B translucent frosted Deskbar (Light & Dark modes, no dock)
//! - Full support for all 6 native RenkuOS screen positions (Bottom, Top,
//!   Top-Right, Top-Left, Bottom-Right, Bottom-Left)
//! - Ordered Pinned Apps with drag-to-reorder, Tracker drop-to-pin, right-click
//!   pin/unpin, and running/active indicators
//! - Concept C live roll-over Window Preview Popover (`BPrivate::get_window_preview`)
//!   with golden active-window tab, hover close `×`, click-to-focus, `New Window`,
//!   and `Pin`/`Unpin`
//! - Native RenkuOS App Menu, Spotlight, Mission Control, Control Center,
//!   Notification Center, and event-driven live System Tray

#![forbid(unsafe_code)]

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyWindowHandle, App, AppContext, Application, Bounds, Context, Entity, FocusHandle,
    ImageSource, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, Render, RenderImage, ScrollDelta, ScrollEvent, SharedString,
    StatefulInteractiveElement, Styled, Window, WindowBounds, WindowKind, WindowOptions, div, img,
    point, px, rgb, rgba, size,
};
use gpui_renku::{RenkuPlatform, WindowFlags};
use image::{Frame, RgbaImage};
use renku_deskbar::bridge::{self, DeskbarIpcCommand, ScreenInfo, TeamWindowInfo, TrayStatus};
use renku_deskbar::i18n::Catalog;
use renku_deskbar::icons::{DeskbarIcon, deskbar_icon_image};
use renku_deskbar::instance::{acquire_instance, pid_file_path};
use renku_deskbar::menu::{
    MENU_SLIDE_DURATION_SECS, MenuAppEntry, MenuFolderNav, MenuSection, MenuSlideDirection,
    eval_menu_slide, load_system_applications, load_system_preferences,
};
use renku_deskbar::pinned::{
    PinnedApp, PinnedSlot, PinnedStore, RunningAppEntry, merge_pinned_and_running,
};
use renku_deskbar::position::{
    DeskbarPosition, DeskbarSettings, ScreenRect, compute_bar_rect_with_tray_height,
    compute_popover_rect,
};
use renku_deskbar::preview::{
    HoverPreviewController, HoverTransition, MAX_PREVIEW_CARDS, PREVIEW_CARD_GAP, PREVIEW_CARD_H,
    PREVIEW_CARD_W, PREVIEW_PADDING, PointerPopoverAction, PreviewAnchor,
    compute_preview_popover_size, evaluate_global_pointer, reconcile_anchor_with_pointer,
    rect_contains, truncate_title,
};
use renku_deskbar::replicants::{
    HORIZONTAL_TRAY_HEIGHT, ReplicantTrayMetrics, VERTICAL_CLOCK_ROW_HEIGHT,
    VERTICAL_HEADER_HEIGHT, VERTICAL_STATUS_GAP_Y, VERTICAL_STATUS_PADDING_Y, clock_box_width,
    compute_tray_frame_horizontal, compute_tray_frame_vertical, vertical_status_tray_height,
};
use smallvec::smallvec;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

const HAIKU_GOLD_HEX: u32 = 0xFFCB00;
const RENKU_BLUE_HEX: u32 = 0x336698;
const RUBY_BADGE_HEX: u32 = 0xE5534B;
const DRAG_THRESHOLD_PX: f32 = 10.0;
const MENU_PANE_WIDTH: f32 = 302.0;
const VISIBLE_MENU_ROOT_ROWS: usize = 11;
const VISIBLE_MENU_FOLDER_ROWS: usize = 10;

#[derive(Clone, Copy)]
struct Palette {
    bar_bg: u32,
    bar_border: u32,
    divider: u32,
    text: u32,
    subtext: u32,
    dim_icon: u32,
    btn_hover_rgba: u32,
    btn_active_rgba: u32,
    pill_bg_rgba: u32,
    pill_border_rgba: u32,
    popover_bg: u32,
    popover_border: u32,
    card_bg: u32,
    card_border: u32,
    card_tab_inactive_bg: u32,
    card_tab_inactive_fg: u32,
    footer_sep: u32,
}

impl Palette {
    fn for_mode(is_dark: bool) -> Self {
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
            }
        }
    }
}

fn rgb_alpha(color: u32, alpha: f32) -> u32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    (color << 8) | a
}

fn deskbar_bar_flags(always_on_top: bool) -> WindowFlags {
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
#[allow(dead_code)]
enum ShellApp {
    Spotlight,
    MissionControl,
    ControlCenter,
    NotificationCenter,
}

impl ShellApp {
    const fn binary_name(self) -> &'static str {
        match self {
            Self::Spotlight => "RenkuSpotLight",
            Self::MissionControl => "RenkuMissionControl",
            Self::ControlCenter => "RenkuControlCenter",
            Self::NotificationCenter => "RenkuNotificationCenter",
        }
    }

    const fn signature(self) -> &'static str {
        match self {
            Self::Spotlight => "application/x-vnd.RenkuOS-Spotlight",
            Self::MissionControl => "application/x-vnd.RenkuOS-MissionControl",
            Self::ControlCenter => "application/x-vnd.RenkuOS-ControlCenter",
            Self::NotificationCenter => "application/x-vnd.RenkuOS-NotificationCenter",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaunchMode {
    Preview,
    ReplaceExisting,
    ClaimSystem,
}

fn resolve_launch_mode(replace_flag: bool, preview_flag: bool, legacy_running: bool) -> LaunchMode {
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

fn deskbar_popover_flags() -> WindowFlags {
    WindowFlags(
        WindowFlags::BORDERLESS.0
            | WindowFlags::FLOATING.0
            | WindowFlags::ALL_WORKSPACES.0
            | WindowFlags::AVOID_FOCUS.0
            | WindowFlags::SHADOW.0,
    )
}

fn bgra_to_render_image(width: u32, height: u32, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    let img = RgbaImage::from_raw(width, height, bgra)?;
    Some(Arc::new(RenderImage::new(smallvec![Frame::new(img)])))
}

#[derive(Clone)]
struct PreviewWindowCard {
    info: TeamWindowInfo,
    thumbnail: Option<Arc<RenderImage>>,
}

#[derive(Clone)]
struct PreviewContent {
    anchor: PreviewAnchor,
    windows: Vec<PreviewWindowCard>,
}

#[derive(Clone)]
struct ContextMenuTarget {
    signature: String,
    path: String,
    name: String,
    is_pinned: bool,
    pinned_index: Option<usize>,
    pinned_total: usize,
    running: bool,
    team_ids: Vec<i32>,
    anchor_local: ScreenRect,
}

#[derive(Clone)]
enum PopoverMode {
    Hidden,
    WindowPreview(PreviewContent),
    RenkuMenu {
        section: MenuSection,
        anchor_local: ScreenRect,
    },
    AppContext(ContextMenuTarget),
}

#[derive(Clone)]
struct MenuPaneSnapshot {
    folder_title: Option<String>,
    entries: Vec<MenuAppEntry>,
    scroll_offset: usize,
}

#[derive(Clone)]
struct MenuSlideAnim {
    direction: MenuSlideDirection,
    started_at: Instant,
    outgoing: MenuPaneSnapshot,
    frozen_progress: Option<f32>,
}

struct PreparedMenuPane {
    folder_title: Option<String>,
    total_entries: usize,
    visible_rows: usize,
    scroll_offset: usize,
    max_scroll: usize,
    rows: Vec<(MenuAppEntry, Option<Arc<RenderImage>>, bool)>,
}

struct MenuPaneLabels {
    pin_short: String,
    unpin_short: String,
    empty_folder: String,
}

fn parse_open_menu_arg(arg: &str) -> Option<(MenuSection, Vec<String>)> {
    if arg == "--open-menu" || arg == "--open-menu=applications" {
        Some((MenuSection::Applications, Vec::new()))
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
struct PinDragState {
    from_idx: usize,
    start_x: f32,
    start_y: f32,
    active: bool,
    over_idx: usize,
    path: String,
    signature: String,
    team_ids: Vec<i32>,
}

struct SharedState {
    platform: Rc<RenkuPlatform>,
    bar_handle: AnyWindowHandle,
    popover_handle: AnyWindowHandle,
    bar_entity: Option<Entity<DeskbarView>>,
    popover_entity: Option<Entity<PopoverView>>,
    settings: DeskbarSettings,
    settings_path: std::path::PathBuf,
    pinned_store: PinnedStore,
    pinned_path: std::path::PathBuf,
    pinned_slots: Vec<PinnedSlot>,
    running_apps: Vec<RunningAppEntry>,
    screen: ScreenInfo,
    bar_rect: ScreenRect,
    popover_rect: Option<ScreenRect>,
    last_mouse_buttons: u32,
    tray: TrayStatus,
    replicants: ReplicantTrayMetrics,
    last_tray_config: Option<(ScreenRect, bool, u32, u32, bool)>,
    force_dark: Option<bool>,
    catalog: Catalog,
    icon_cache: HashMap<String, Option<Arc<RenderImage>>>,
    stale_preview_images: Vec<Arc<RenderImage>>,
    menu_apps: Vec<MenuAppEntry>,
    menu_prefs: Vec<MenuAppEntry>,
    menu_nav: MenuFolderNav,
    menu_slide: Option<MenuSlideAnim>,
    hover_ctrl: HoverPreviewController,
    manual_preview_lock: bool,
    popover: PopoverMode,
    pin_drag: Option<PinDragState>,
    last_tick: Instant,
    last_clock_refresh: Instant,
    last_apps_refresh: Instant,
}

impl SharedState {
    fn palette(&self) -> Palette {
        let dark = self.force_dark.unwrap_or(self.tray.is_dark);
        Palette::for_mode(dark)
    }

    fn icon_for(&mut self, path: &str, signature: &str) -> Option<Arc<RenderImage>> {
        let key = if !signature.is_empty() {
            signature.to_ascii_lowercase()
        } else {
            path.to_string()
        };
        if let Some(cached) = self.icon_cache.get(&key) {
            return cached.clone();
        }
        let img = bridge::load_app_icon_bgra(path, signature, 32)
            .and_then(|bytes| bgra_to_render_image(32, 32, bytes));
        self.icon_cache.insert(key, img.clone());
        img
    }

    fn recompute_bar_frame(&mut self) -> bool {
        let next_rect = compute_bar_rect_with_tray_height(
            self.screen.bounds,
            self.settings.position,
            self.settings.expanded,
            self.pinned_slots.len(),
            self.running_apps.len(),
            self.replicants.content_h,
        );
        let moved = (next_rect.x - self.bar_rect.x).abs() >= 1.0
            || (next_rect.y - self.bar_rect.y).abs() >= 1.0
            || (next_rect.w - self.bar_rect.w).abs() >= 1.0
            || (next_rect.h - self.bar_rect.h).abs() >= 1.0;
        if moved {
            self.bar_rect = next_rect;
            self.platform.set_window_frame(
                self.bar_handle,
                next_rect.x,
                next_rect.y,
                next_rect.w.round() as u32,
                next_rect.h.round() as u32,
            );
        }
        moved
    }

    fn sync_replicant_tray(&mut self) {
        let p = self.palette();
        let pos = self.settings.position;
        let vertical = pos.is_vertical();
        let frame = if vertical {
            compute_tray_frame_vertical(
                self.bar_rect.w,
                self.bar_rect.h,
                pos,
                self.replicants.content_h,
            )
        } else {
            let clock_w = clock_box_width(self.settings.show_date, self.settings.show_seconds);
            compute_tray_frame_horizontal(
                self.bar_rect.w,
                self.bar_rect.h,
                clock_w,
                self.replicants.content_w,
            )
        };
        let cfg = match frame {
            Some(r) => (r, true, p.bar_bg, p.text, vertical),
            None => {
                let wrap_w = if vertical {
                    (self.bar_rect.w - 21.0).max(64.0)
                } else {
                    1.0
                };
                (
                    ScreenRect::new(0.0, 0.0, wrap_w, 1.0),
                    false,
                    p.bar_bg,
                    p.text,
                    vertical,
                )
            }
        };
        if self.last_tray_config != Some(cfg) {
            self.last_tray_config = Some(cfg);
            bridge::configure_replicant_tray(
                cfg.0.x, cfg.0.y, cfg.0.w, cfg.0.h, cfg.1, cfg.2, cfg.3, cfg.4,
            );
        }
    }

    fn refresh_screen_if_changed(&mut self, cx: &mut App) -> bool {
        let next = bridge::query_screen();
        let changed = (next.bounds.w - self.screen.bounds.w).abs() >= 1.0
            || (next.bounds.h - self.screen.bounds.h).abs() >= 1.0;
        if !changed {
            return false;
        }
        self.screen = next;
        self.hide_popover(cx);
        self.recompute_bar_frame();
        self.last_tray_config = None;
        self.sync_replicant_tray();
        true
    }

    fn refresh_replicants(&mut self) -> bool {
        let next = bridge::query_replicant_tray_metrics();
        let changed = next != self.replicants;
        self.replicants = next;
        if self.settings.position.is_vertical() {
            self.recompute_bar_frame();
        }
        self.sync_replicant_tray();
        changed
    }

    fn refresh_teams(&mut self) -> bool {
        let live = bridge::list_running_teams();
        let (slots, unpinned) = merge_pinned_and_running(&self.pinned_store, &live);
        let changed = slots != self.pinned_slots || unpinned != self.running_apps;
        self.pinned_slots = slots;
        self.running_apps = unpinned;
        if self.settings.position.is_vertical() && self.recompute_bar_frame() {
            self.sync_replicant_tray();
        }
        changed
    }

    fn refresh_clock_only(&mut self) -> bool {
        let prev_dark = self.tray.is_dark;
        let mut next = self.tray;
        bridge::refresh_local_clock(&mut next);
        let changed = !self.tray.visually_equal(&next, self.settings.show_seconds);
        self.tray = next;
        if prev_dark != self.tray.is_dark {
            self.sync_replicant_tray();
        }
        changed
    }

    fn stash_preview_thumbnails(&mut self) {
        if let PopoverMode::WindowPreview(content) = &mut self.popover {
            for card in &mut content.windows {
                if let Some(img) = card.thumbnail.take() {
                    self.stale_preview_images.push(img);
                }
            }
        }
    }

    fn is_popover_open(&self) -> bool {
        !matches!(self.popover, PopoverMode::Hidden)
    }

    fn active_preview_anchor_screen(&self) -> Option<ScreenRect> {
        let local = match &self.popover {
            PopoverMode::WindowPreview(c) => Some(c.anchor.anchor_local),
            _ => self.hover_ctrl.pending_anchor().map(|a| a.anchor_local),
        }?;
        Some(ScreenRect::new(
            self.bar_rect.x + local.x,
            self.bar_rect.y + local.y,
            local.w,
            local.h,
        ))
    }

    fn refresh_menus(&mut self) {
        self.menu_apps = load_system_applications();
        self.menu_prefs = load_system_preferences();
    }

    fn reset_menu_navigation(&mut self) {
        self.menu_nav.reset();
        self.menu_slide = None;
    }

    fn menu_root_for(&self, section: MenuSection) -> &[MenuAppEntry] {
        match section {
            MenuSection::Applications => &self.menu_apps,
            MenuSection::Preferences => &self.menu_prefs,
            MenuSection::Position => &[],
        }
    }

    fn snapshot_active_menu_pane(&self, section: MenuSection) -> MenuPaneSnapshot {
        let entries = self.menu_nav.resolve(self.menu_root_for(section)).to_vec();
        MenuPaneSnapshot {
            folder_title: self.menu_nav.current_folder().map(str::to_string),
            entries,
            scroll_offset: self.menu_nav.scroll_offset(),
        }
    }

    fn prepare_menu_pane(
        &mut self,
        snapshot: &MenuPaneSnapshot,
        pinned_paths: &[String],
    ) -> PreparedMenuPane {
        let visible_rows = if snapshot.folder_title.is_some() {
            VISIBLE_MENU_FOLDER_ROWS
        } else {
            VISIBLE_MENU_ROOT_ROWS
        };
        let total_entries = snapshot.entries.len();
        let max_scroll = total_entries.saturating_sub(visible_rows);
        let scroll_offset = snapshot.scroll_offset.min(max_scroll);
        let rows = snapshot
            .entries
            .iter()
            .skip(scroll_offset)
            .take(visible_rows)
            .map(|e| {
                let ic = self.icon_for(&e.path, "");
                let is_pin = !e.is_folder && pinned_paths.iter().any(|pp| pp == &e.path);
                (e.clone(), ic, is_pin)
            })
            .collect();
        PreparedMenuPane {
            folder_title: snapshot.folder_title.clone(),
            total_entries,
            visible_rows,
            scroll_offset,
            max_scroll,
            rows,
        }
    }

    fn open_menu_folder(
        &mut self,
        section: MenuSection,
        folder_name: String,
        frozen_progress: Option<f32>,
        cx: &mut App,
    ) {
        let outgoing = self.snapshot_active_menu_pane(section);
        self.menu_nav.enter_folder(folder_name);
        self.menu_slide = Some(MenuSlideAnim {
            direction: MenuSlideDirection::ForwardLeft,
            started_at: Instant::now(),
            outgoing,
            frozen_progress,
        });
        self.notify_popover(cx);
    }

    fn close_menu_folder(&mut self, section: MenuSection, cx: &mut App) -> bool {
        if self.menu_nav.is_at_root() {
            return false;
        }
        let outgoing = self.snapshot_active_menu_pane(section);
        self.menu_nav.go_back();
        self.menu_slide = Some(MenuSlideAnim {
            direction: MenuSlideDirection::BackRight,
            started_at: Instant::now(),
            outgoing,
            frozen_progress: None,
        });
        self.notify_popover(cx);
        true
    }

    fn save_pins(&self) {
        let _ = self.pinned_store.save(&self.pinned_path);
    }

    fn save_settings(&self) {
        let _ = self.settings.save(&self.settings_path);
    }

    fn set_position(&mut self, pos: DeskbarPosition, expanded: bool, cx: &mut App) {
        self.settings.position = pos;
        self.settings.expanded = expanded;
        self.save_settings();
        bridge::update_deskbar_ipc_state(pos, expanded, self.settings.always_on_top);
        self.hide_popover(cx);

        self.screen = bridge::query_screen();
        let rect = compute_bar_rect_with_tray_height(
            self.screen.bounds,
            pos,
            expanded,
            self.pinned_slots.len(),
            self.running_apps.len(),
            self.replicants.content_h,
        );
        self.bar_rect = rect;
        self.platform.set_window_frame(
            self.bar_handle,
            rect.x,
            rect.y,
            rect.w.round() as u32,
            rect.h.round() as u32,
        );
        self.last_tray_config = None;
        self.sync_replicant_tray();
        self.notify_both(cx);
    }

    fn set_always_on_top(&mut self, on_top: bool, cx: &mut App) {
        self.settings.always_on_top = on_top;
        self.save_settings();
        bridge::update_deskbar_ipc_state(self.settings.position, self.settings.expanded, on_top);
        self.platform.set_window_always_on_top(self.bar_handle, on_top);
        self.notify_both(cx);
    }

    fn open_preview_popover(&mut self, anchor: PreviewAnchor, cx: &mut App) {
        bridge::keep_window_previews(true);
        let wins = bridge::list_team_windows(&anchor.team_ids);
        let mut cards = Vec::with_capacity(wins.len().min(MAX_PREVIEW_CARDS));
        for w in wins.into_iter().take(MAX_PREVIEW_CARDS) {
            let thumb = bridge::capture_window_preview(w.token, 260, 164)
                .and_then(|c| bgra_to_render_image(c.width, c.height, c.bgra));
            cards.push(PreviewWindowCard {
                info: w,
                thumbnail: thumb,
            });
        }
        let (pw, ph) = compute_preview_popover_size(cards.len(), self.screen.bounds.w);
        let pop_rect = compute_popover_rect(
            self.screen.bounds,
            self.bar_rect,
            self.settings.position,
            anchor.anchor_local,
            pw,
            ph,
        );
        self.stash_preview_thumbnails();
        self.popover = PopoverMode::WindowPreview(PreviewContent {
            anchor,
            windows: cards,
        });
        self.popover_rect = Some(pop_rect);
        self.platform.set_window_frame(
            self.popover_handle,
            pop_rect.x,
            pop_rect.y,
            pop_rect.w.round() as u32,
            pop_rect.h.round() as u32,
        );
        self.platform.set_window_visible(self.popover_handle, true);
        self.notify_popover(cx);
    }

    fn toggle_renku_menu(&mut self, anchor_local: ScreenRect, cx: &mut App) {
        if matches!(self.popover, PopoverMode::RenkuMenu { .. }) {
            self.hide_popover(cx);
            return;
        }
        let _ = self.hover_ctrl.dismiss();
        self.stash_preview_thumbnails();
        self.refresh_menus();
        self.reset_menu_navigation();
        let (pw, ph) = (324.0f32, 430.0f32);
        let pop_rect = compute_popover_rect(
            self.screen.bounds,
            self.bar_rect,
            self.settings.position,
            anchor_local,
            pw,
            ph,
        );
        self.popover = PopoverMode::RenkuMenu {
            section: MenuSection::Applications,
            anchor_local,
        };
        self.popover_rect = Some(pop_rect);
        self.platform.set_window_frame(
            self.popover_handle,
            pop_rect.x,
            pop_rect.y,
            pop_rect.w.round() as u32,
            pop_rect.h.round() as u32,
        );
        self.platform.set_window_visible(self.popover_handle, true);
        self.notify_both(cx);
    }

    fn open_context_menu(&mut self, target: ContextMenuTarget, cx: &mut App) {
        let _ = self.hover_ctrl.dismiss();
        self.stash_preview_thumbnails();
        let rows = 3 + usize::from(target.is_pinned) * 2 + usize::from(target.running);
        let pw = 204.0f32;
        let ph = (rows as f32 * 30.0 + 44.0).clamp(136.0, 260.0);
        let pop_rect = compute_popover_rect(
            self.screen.bounds,
            self.bar_rect,
            self.settings.position,
            target.anchor_local,
            pw,
            ph,
        );
        let was_menu = matches!(self.popover, PopoverMode::RenkuMenu { .. });
        self.popover = PopoverMode::AppContext(target);
        self.popover_rect = Some(pop_rect);
        self.platform.set_window_frame(
            self.popover_handle,
            pop_rect.x,
            pop_rect.y,
            pop_rect.w.round() as u32,
            pop_rect.h.round() as u32,
        );
        self.platform.set_window_visible(self.popover_handle, true);
        if was_menu {
            self.notify_both(cx);
        } else {
            self.notify_popover(cx);
        }
    }

    fn hide_popover(&mut self, cx: &mut App) {
        if matches!(self.popover, PopoverMode::Hidden) {
            return;
        }
        let was_menu = matches!(self.popover, PopoverMode::RenkuMenu { .. });
        self.stash_preview_thumbnails();
        self.reset_menu_navigation();
        self.popover = PopoverMode::Hidden;
        self.popover_rect = None;
        self.manual_preview_lock = false;
        self.platform.set_window_visible(self.popover_handle, false);
        if was_menu {
            self.notify_bar(cx);
        }
    }

    /// Cancels hover previews and hides any open Deskbar popover before
    /// launching a companion RenkuOS shell overlay so popovers never occlude
    /// Mission Control, Spotlight, Control Center, or Notification Center.
    fn launch_shell_overlay(&mut self, app: ShellApp, cx: &mut App) {
        let _ = self.hover_ctrl.dismiss();
        self.hide_popover(cx);
        let _ = bridge::launch_shell_app(app.binary_name(), app.signature());
    }

    fn activate_or_launch_app(&mut self, path: &str, sig: &str, team_ids: &[i32], cx: &mut App) {
        // Focus or launch the target application BEFORE tearing down popovers
        // so widget clicks feel immediate.
        let mut handled = false;
        if !team_ids.is_empty() {
            let wins = bridge::list_team_windows(team_ids);
            if let Some(first) = wins.first() {
                bridge::focus_window(first.token, first.workspaces);
                handled = true;
            }
        }
        if !handled && !path.is_empty() && bridge::launch_path(path) {
            handled = true;
        }
        if !handled && !sig.is_empty() {
            let _ = bridge::launch_signature(sig);
        }
        let _ = self.hover_ctrl.dismiss();
        self.hide_popover(cx);
    }

    fn handle_dropped_paths(&mut self, cx: &mut App) {
        let paths = self.platform.poll_dropped_paths(self.bar_handle);
        if paths.is_empty() {
            return;
        }
        let mut added = false;
        for p in paths {
            if let Some((sig, name)) = bridge::inspect_app_path(&p)
                && self.pinned_store.pin(PinnedApp {
                    signature: sig,
                    path: p,
                    display_name: name,
                })
            {
                added = true;
            }
        }
        if added {
            self.save_pins();
            self.refresh_teams();
            self.notify_bar(cx);
        }
    }

    fn notify_bar(&self, cx: &mut App) {
        if let Some(bar) = &self.bar_entity {
            cx.update_entity(bar, |_, cx| cx.notify());
        }
    }

    fn notify_popover(&self, cx: &mut App) {
        if let Some(pop) = &self.popover_entity {
            cx.update_entity(pop, |_, cx| cx.notify());
        }
    }

    fn notify_both(&self, cx: &mut App) {
        self.notify_bar(cx);
        if self.is_popover_open() {
            self.notify_popover(cx);
        }
    }
}

struct DeskbarView {
    shared: Rc<RefCell<SharedState>>,
    focus_handle: FocusHandle,
}

impl DeskbarView {
    fn new(shared: Rc<RefCell<SharedState>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let shared_loop = shared.clone();
        // Adaptive event-driven sync task: ticks at 40ms while a popover or
        // hover timer is active (instant outside-click & roll-out dismissal),
        // and sleeps 250ms when idle with zero idle redraws and zero OS thread churn.
        cx.spawn_in(window, async move |_this, cx| {
            let mut sleep_ms = 250u64;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(sleep_ms))
                    .await;
                let next_sleep = cx.update(|_window, cx| {
                    let mut st = shared_loop.borrow_mut();
                    let now = Instant::now();
                    let dt = now.duration_since(st.last_tick);
                    st.last_tick = now;

                    // 1. Drain Tracker drag-and-drop pinning paths
                    st.handle_dropped_paths(cx);

                    // 2. Drain BDeskbar IPC commands (SetLocation / Expand / AlwaysOnTop)
                    while let Some(cmd) = bridge::poll_deskbar_ipc_command() {
                        match cmd {
                            DeskbarIpcCommand::SetLocation { position, expanded } => {
                                st.set_position(position, expanded, cx);
                            }
                            DeskbarIpcCommand::Expand(exp) => {
                                let pos = st.settings.position;
                                st.set_position(pos, exp, cx);
                            }
                            DeskbarIpcCommand::AlwaysOnTop(on_top) => {
                                st.set_always_on_top(on_top, cx);
                            }
                            DeskbarIpcCommand::AutoRaise(v) => {
                                st.settings.auto_raise = v;
                                st.save_settings();
                            }
                            DeskbarIpcCommand::AutoHide(v) => {
                                st.settings.auto_hide = v;
                                st.save_settings();
                            }
                        }
                    }

                    // 3. Global pointer evaluation (ONLY while popover open or hover pending):
                    //    - Dismisses Menu / ContextMenu / WindowPreview on outside desktop click
                    //    - Dismisses WindowPreview reliably as soon as pointer rolls off icon/popover
                    let pointer_active = st.is_popover_open() || st.hover_ctrl.is_busy();
                    if pointer_active {
                        if let Some((mx, my, buttons)) =
                            st.platform.query_mouse_screen(st.bar_handle)
                        {
                            let prev_buttons = st.last_mouse_buttons;
                            st.last_mouse_buttons = buttons;
                            let preview_anchor = if st.manual_preview_lock {
                                None
                            } else {
                                st.active_preview_anchor_screen()
                            };
                            let action = evaluate_global_pointer(
                                mx,
                                my,
                                buttons,
                                prev_buttons,
                                st.bar_rect,
                                st.popover_rect,
                                preview_anchor,
                                st.settings.position,
                            );
                            match action {
                                PointerPopoverAction::DismissNow => {
                                    let _ = st.hover_ctrl.dismiss();
                                    st.hide_popover(cx);
                                }
                                PointerPopoverAction::StartCloseGrace => {
                                    st.hover_ctrl.on_icon_leave();
                                    st.hover_ctrl.on_popover_hover(false);
                                }
                                PointerPopoverAction::KeepOpen => {
                                    let in_pop = st
                                        .popover_rect
                                        .is_some_and(|p| rect_contains(p, mx, my));
                                    if in_pop {
                                        st.hover_ctrl.on_popover_hover(true);
                                    } else {
                                        st.hover_ctrl.on_popover_hover(false);
                                        st.hover_ctrl.on_icon_hover_alive();
                                    }
                                }
                                PointerPopoverAction::None => {}
                            }
                        }
                    } else {
                        st.last_mouse_buttons = 0;
                    }

                    // 4. Advance Concept C roll-over preview debounce / close grace
                    match st.hover_ctrl.tick(dt) {
                        HoverTransition::Open(anchor) => {
                            if st.settings.show_window_previews
                                && !matches!(
                                    st.popover,
                                    PopoverMode::RenkuMenu { .. } | PopoverMode::AppContext(_)
                                )
                            {
                                st.open_preview_popover(anchor, cx);
                            }
                        }
                        HoverTransition::Close => {
                            if matches!(st.popover, PopoverMode::WindowPreview(_)) {
                                st.hide_popover(cx);
                            }
                        }
                        HoverTransition::NoChange => {}
                    }

                    // 5. Event-driven OS watcher updates + screen changes + native replicants + zero-IPC clock
                    bridge::check_slide_hide_watchdog();
                    let ev = bridge::take_watcher_events();
                    let mut bar_dirty = false;
                    if (ev & bridge::EV_TRAY_CLICK) != 0
                        && (st.is_popover_open() || st.hover_ctrl.is_busy())
                    {
                        let _ = st.hover_ctrl.dismiss();
                        st.hide_popover(cx);
                    }
                    if (ev & bridge::EV_SCREEN_CHANGED) != 0 && st.refresh_screen_if_changed(cx) {
                        bar_dirty = true;
                    }
                    if (ev & bridge::EV_REPLICANTS) != 0 && st.refresh_replicants() {
                        bar_dirty = true;
                    }
                    if (ev & bridge::EV_APPS) != 0
                        || now.duration_since(st.last_apps_refresh) >= Duration::from_secs(2)
                    {
                        st.last_apps_refresh = now;
                        if st.refresh_teams() {
                            bar_dirty = true;
                        }
                    }
                    if now.duration_since(st.last_clock_refresh) >= Duration::from_secs(1) {
                        st.last_clock_refresh = now;
                        if st.refresh_screen_if_changed(cx) {
                            bar_dirty = true;
                        }
                        if st.refresh_clock_only() {
                            bar_dirty = true;
                        }
                    }
                    if bar_dirty {
                        st.notify_bar(cx);
                    }

                    if st.is_popover_open() || st.hover_ctrl.is_busy() {
                        40u64
                    } else {
                        250u64
                    }
                });
                match next_sleep {
                    Ok(ms) => sleep_ms = ms,
                    Err(_) => break,
                }
            }
        })
        .detach();

        Self {
            shared,
            focus_handle,
        }
    }

    fn render_horizontal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut st = self.shared.borrow_mut();
        let p = st.palette();
        let pos = st.settings.position;
        let menu_open = matches!(st.popover, PopoverMode::RenkuMenu { .. });
        let tray = st.tray;
        let bar_w = st.bar_rect.w;
        let bar_h = st.bar_rect.h;
        let replicant_metrics = st.replicants;
        let show_date = st.settings.show_date;
        let show_seconds = st.settings.show_seconds;
        let date_text = st
            .catalog
            .format_short_date(tray.weekday_sun0, tray.day, tray.month);
        let time_text = if show_seconds {
            format!("{:02}:{:02}:{:02}", tray.hour, tray.minute, tray.second)
        } else {
            format!("{:02}:{:02}", tray.hour, tray.minute)
        };

        // Pre-resolve cached HVIF icons so we release mutable borrow before closures
        let pinned_items: Vec<(usize, PinnedSlot, Option<Arc<RenderImage>>)> = st
            .pinned_slots
            .clone()
            .into_iter()
            .enumerate()
            .map(|(i, slot)| {
                let ic = st.icon_for(&slot.app.path, &slot.app.signature);
                (i, slot, ic)
            })
            .collect();
        let running_items: Vec<(usize, RunningAppEntry, Option<Arc<RenderImage>>)> = st
            .running_apps
            .clone()
            .into_iter()
            .enumerate()
            .map(|(i, app)| {
                let ic = st.icon_for(&app.path, &app.signature);
                (i, app, ic)
            })
            .collect();
        let drag_state = st.pin_drag.clone();
        let total_pins = pinned_items.len();
        drop(st);

        let shared_root = self.shared.clone();
        let mut bar = div()
            .id("renku-deskbar-h")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(rgb(p.bar_bg))
            .when(pos == DeskbarPosition::Bottom, |d| {
                d.border_t_1().border_color(rgb(p.bar_border))
            })
            .when(pos == DeskbarPosition::Top, |d| {
                d.border_b_1().border_color(rgb(p.bar_border))
            })
            .px(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .on_mouse_move({
                let sh = shared_root.clone();
                move |ev: &MouseMoveEvent, _, cx| {
                    let mut st = sh.borrow_mut();
                    let Some(drag) = st.pin_drag.as_mut() else {
                        return;
                    };
                    let mx: f32 = ev.position.x.into();
                    let my: f32 = ev.position.y.into();
                    if !drag.active
                        && ((mx - drag.start_x).hypot(my - drag.start_y) >= DRAG_THRESHOLD_PX)
                    {
                        drag.active = true;
                        st.notify_bar(cx);
                    }
                }
            })
            .on_mouse_up(MouseButton::Left, {
                let sh = shared_root.clone();
                move |_, _, cx| {
                    let mut st = sh.borrow_mut();
                    let Some(drag) = st.pin_drag.take() else {
                        return;
                    };
                    if drag.active {
                        if drag.from_idx != drag.over_idx
                            && st.pinned_store.move_index(drag.from_idx, drag.over_idx)
                        {
                            st.save_pins();
                            st.refresh_teams();
                        }
                        st.notify_bar(cx);
                    } else {
                        st.activate_or_launch_app(&drag.path, &drag.signature, &drag.team_ids, cx);
                    }
                }
            })
            .on_mouse_down(MouseButton::Left, {
                let sh = shared_root.clone();
                move |_, _, cx| {
                    let mut st = sh.borrow_mut();
                    if st.is_popover_open() {
                        let _ = st.hover_ctrl.dismiss();
                        st.hide_popover(cx);
                    }
                }
            })
            .on_hover({
                let sh = shared_root.clone();
                move |hovering: &bool, _, _| {
                    if !*hovering {
                        sh.borrow_mut().hover_ctrl.on_icon_leave();
                    }
                }
            });

        // LEFT: RenkuOS Leaf Menu + Spotlight + Mission Control
        let left_cluster = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .flex_shrink_0()
            .child(
                div()
                    .id("db-renku-menu-btn")
                    .cursor_pointer()
                    .w(px(104.0))
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded(px(6.0))
                    .bg(rgba(if menu_open {
                        p.btn_active_rgba
                    } else {
                        0x0000_0000
                    }))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(7.0))
                    .on_mouse_down(MouseButton::Left, {
                        let sh = self.shared.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            sh.borrow_mut()
                                .toggle_renku_menu(ScreenRect::new(8.0, 4.0, 108.0, 36.0), cx);
                        }
                    })
                    .child(
                        img(deskbar_icon_image(DeskbarIcon::RenkuLeaf, 19, p.text))
                            .w(px(19.0))
                            .h(px(19.0)),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(rgb(p.text))
                            .whitespace_nowrap()
                            .child("RenkuOS"),
                    ),
            )
            .child(
                div()
                    .id("db-spotlight-btn")
                    .cursor_pointer()
                    .w(px(30.0))
                    .h(px(30.0))
                    .rounded(px(6.0))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_mouse_down(MouseButton::Left, {
                        let sh = self.shared.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            sh.borrow_mut()
                                .launch_shell_overlay(ShellApp::Spotlight, cx);
                        }
                    })
                    .child(
                        img(deskbar_icon_image(DeskbarIcon::Spotlight, 16, p.text))
                            .w(px(16.0))
                            .h(px(16.0)),
                    ),
            )
            .child(
                div()
                    .id("db-mc-btn")
                    .cursor_pointer()
                    .w(px(30.0))
                    .h(px(30.0))
                    .rounded(px(6.0))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_mouse_down(MouseButton::Left, {
                        let sh = self.shared.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            sh.borrow_mut()
                                .launch_shell_overlay(ShellApp::MissionControl, cx);
                        }
                    })
                    .child(
                        img(deskbar_icon_image(DeskbarIcon::MissionControl, 16, p.text))
                            .w(px(16.0))
                            .h(px(16.0)),
                    ),
            )
            .child(div().w(px(1.0)).h(px(22.0)).mx(px(4.0)).bg(rgb(p.divider)));

        // CENTER: Pinned Apps Strip + Divider + Unpinned Running App Pills
        let mut center = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .overflow_hidden();

        // Exact anchor x for horizontal pinned icons:
        // 8 (bar pad) + 104 (RenkuOS) + 4 + 30 (Spot) + 4 + 30 (MC) + 4 + 9 (divider) + 6 (gap) = 199px
        let pin_base_x = 199.0f32;
        for (idx, slot, icon_opt) in pinned_items {
            let icon_x = pin_base_x + (idx as f32) * 42.0;
            let anchor_rect = ScreenRect::new(icon_x, 3.0, 38.0, 38.0);
            let is_drag_target = drag_state
                .as_ref()
                .is_some_and(|d| d.active && d.over_idx == idx);
            let slot_for_click = slot.clone();
            let slot_for_rclick = slot.clone();
            let slot_for_hover = slot.clone();

            let mut tile = div()
                .id(("db-pin-h", idx))
                .cursor_pointer()
                .relative()
                .w(px(38.0))
                .h(px(36.0))
                .rounded(px(7.0))
                .bg(rgba(if slot.active {
                    p.btn_active_rgba
                } else {
                    0x0000_0000
                }))
                .when(is_drag_target, |d| {
                    d.border_1().border_color(rgb(HAIKU_GOLD_HEX))
                })
                .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .on_hover({
                    let sh = self.shared.clone();
                    move |hovering: &bool, window, cx| {
                        let mut st = sh.borrow_mut();
                        if let Some(drag) = st.pin_drag.as_mut()
                            && drag.active
                            && *hovering
                        {
                            drag.over_idx = idx;
                            st.notify_bar(cx);
                            return;
                        }
                        if *hovering {
                            if slot_for_hover.running && st.settings.show_window_previews {
                                let mp = window.mouse_position();
                                let resolved_anchor = reconcile_anchor_with_pointer(
                                    anchor_rect,
                                    f32::from(mp.x),
                                    f32::from(mp.y),
                                );
                                let anchor = PreviewAnchor {
                                    signature: slot_for_hover.app.signature.clone(),
                                    path: slot_for_hover.app.path.clone(),
                                    app_name: slot_for_hover.app.display_name.clone(),
                                    is_pinned: true,
                                    team_ids: slot_for_hover.team_ids.clone(),
                                    anchor_local: resolved_anchor,
                                };
                                st.manual_preview_lock = false;
                                if let HoverTransition::Open(a) = st.hover_ctrl.on_icon_enter(anchor)
                                {
                                    st.open_preview_popover(a, cx);
                                }
                            } else {
                                st.hover_ctrl.on_icon_leave();
                            }
                        } else {
                            st.hover_ctrl.on_icon_leave_for(
                                &slot_for_hover.app.signature,
                                &slot_for_hover.app.path,
                            );
                        }
                    }
                })
                .on_mouse_down(MouseButton::Left, {
                    let sh = self.shared.clone();
                    move |ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let sx: f32 = ev.position.x.into();
                        let sy: f32 = ev.position.y.into();
                        let mut st = sh.borrow_mut();
                        if st.is_popover_open() {
                            let _ = st.hover_ctrl.dismiss();
                            st.hide_popover(cx);
                        }
                        st.pin_drag = Some(PinDragState {
                            from_idx: idx,
                            start_x: sx,
                            start_y: sy,
                            active: false,
                            over_idx: idx,
                            path: slot_for_click.app.path.clone(),
                            signature: slot_for_click.app.signature.clone(),
                            team_ids: slot_for_click.team_ids.clone(),
                        });
                    }
                })
                .on_mouse_down(MouseButton::Right, {
                    let sh = self.shared.clone();
                    move |_, _, cx| {
                        cx.stop_propagation();
                        sh.borrow_mut().open_context_menu(
                            ContextMenuTarget {
                                signature: slot_for_rclick.app.signature.clone(),
                                path: slot_for_rclick.app.path.clone(),
                                name: slot_for_rclick.app.display_name.clone(),
                                is_pinned: true,
                                pinned_index: Some(idx),
                                pinned_total: total_pins,
                                running: slot_for_rclick.running,
                                team_ids: slot_for_rclick.team_ids.clone(),
                                anchor_local: anchor_rect,
                            },
                            cx,
                        );
                    }
                });

            if let Some(ic) = icon_opt {
                tile = tile.child(img(ImageSource::Render(ic)).w(px(26.0)).h(px(26.0)));
            } else {
                let ch = slot
                    .app
                    .display_name
                    .chars()
                    .next()
                    .unwrap_or('A')
                    .to_ascii_uppercase();
                tile = tile.child(
                    div()
                        .w(px(26.0))
                        .h(px(26.0))
                        .rounded(px(5.0))
                        .bg(rgb(RENKU_BLUE_HEX))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.5))
                        .text_color(rgb(0xFFFFFF))
                        .child(SharedString::from(ch.to_string())),
                );
            }

            if slot.running {
                let indicator_col = if slot.active {
                    HAIKU_GOLD_HEX
                } else {
                    RENKU_BLUE_HEX
                };
                let indicator_w = if slot.active { 16.0 } else { 8.0 };
                tile = tile.child(
                    div()
                        .absolute()
                        .bottom(px(1.5))
                        .w(px(indicator_w))
                        .h(px(3.0))
                        .rounded(px(2.0))
                        .bg(rgb(indicator_col)),
                );
            }
            center = center.child(tile);
        }

        if !running_items.is_empty() {
            center = center.child(div().w(px(1.0)).h(px(22.0)).mx(px(4.0)).bg(rgb(p.divider)));
            let run_base_x = pin_base_x + (total_pins as f32) * 42.0 + 14.0;
            for (idx, app, icon_opt) in running_items {
                let pill_x = run_base_x + (idx as f32) * 140.0;
                let anchor_rect = ScreenRect::new(pill_x, 5.0, 134.0, 34.0);
                let app_click = app.clone();
                let app_rclick = app.clone();
                let app_hover = app.clone();

                let mut pill = div()
                    .id(("db-run-h", idx))
                    .cursor_pointer()
                    .relative()
                    .h(px(30.0))
                    .max_w(px(156.0))
                    .px(px(9.0))
                    .rounded(px(6.0))
                    .bg(rgba(if app.active {
                        p.btn_active_rgba
                    } else {
                        p.pill_bg_rgba
                    }))
                    .border_1()
                    .border_color(if app.active {
                        rgba(rgb_alpha(HAIKU_GOLD_HEX, 0.92))
                    } else {
                        rgba(p.pill_border_rgba)
                    })
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .on_hover({
                        let sh = self.shared.clone();
                        move |hovering: &bool, window, cx| {
                            let mut st = sh.borrow_mut();
                            if *hovering && st.settings.show_window_previews {
                                let mp = window.mouse_position();
                                let resolved_anchor = reconcile_anchor_with_pointer(
                                    anchor_rect,
                                    f32::from(mp.x),
                                    f32::from(mp.y),
                                );
                                let anchor = PreviewAnchor {
                                    signature: app_hover.signature.clone(),
                                    path: app_hover.path.clone(),
                                    app_name: app_hover.name.clone(),
                                    is_pinned: false,
                                    team_ids: app_hover.team_ids.clone(),
                                    anchor_local: resolved_anchor,
                                };
                                st.manual_preview_lock = false;
                                if let HoverTransition::Open(a) = st.hover_ctrl.on_icon_enter(anchor)
                                {
                                    st.open_preview_popover(a, cx);
                                }
                            } else {
                                st.hover_ctrl.on_icon_leave_for(
                                    &app_hover.signature,
                                    &app_hover.path,
                                );
                            }
                        }
                    })
                    .on_mouse_down(MouseButton::Left, {
                        let sh = self.shared.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            sh.borrow_mut().activate_or_launch_app(
                                &app_click.path,
                                &app_click.signature,
                                &app_click.team_ids,
                                cx,
                            );
                        }
                    })
                    .on_mouse_down(MouseButton::Right, {
                        let sh = self.shared.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            sh.borrow_mut().open_context_menu(
                                ContextMenuTarget {
                                    signature: app_rclick.signature.clone(),
                                    path: app_rclick.path.clone(),
                                    name: app_rclick.name.clone(),
                                    is_pinned: false,
                                    pinned_index: None,
                                    pinned_total: total_pins,
                                    running: true,
                                    team_ids: app_rclick.team_ids.clone(),
                                    anchor_local: anchor_rect,
                                },
                                cx,
                            );
                        }
                    });

                if let Some(ic) = icon_opt {
                    pill = pill.child(
                        img(ImageSource::Render(ic))
                            .w(px(18.0))
                            .h(px(18.0))
                            .flex_shrink_0(),
                    );
                }
                pill = pill.child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(12.0))
                        .text_color(rgb(p.text))
                        .child(SharedString::from(app.name)),
                );
                center = center.child(pill);
            }
        }

        // RIGHT: Native Haiku BShelf Replicant Tray ("Status") spacer + Divider + Clock/Date
        let clock_w = clock_box_width(show_date, show_seconds);
        let tray_frame = compute_tray_frame_horizontal(
            bar_w,
            bar_h,
            clock_w,
            replicant_metrics.content_w,
        );

        let mut right_tray = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .flex_shrink_0();

        if let Some(tf) = tray_frame {
            right_tray = right_tray
                .child(
                    div()
                        .id("db-replicant-slot-h")
                        .w(px(tf.w))
                        .h(px(HORIZONTAL_TRAY_HEIGHT))
                        .flex_shrink_0(),
                )
                .child(div().w(px(1.0)).h(px(22.0)).bg(rgb(p.divider)));
        }

        // Clock & Date (explicit fixed width so native "Status" aligns flush to the divider)
        let mut clock_box = div()
            .id("db-clock-btn")
            .cursor_pointer()
            .w(px(clock_w))
            .h(px(34.0))
            .px(px(6.0))
            .rounded(px(6.0))
            .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
            .flex()
            .flex_col()
            .items_end()
            .justify_center()
            .gap(px(1.0))
            .on_mouse_down(MouseButton::Left, {
                let sh = self.shared.clone();
                move |_, _, cx| {
                    cx.stop_propagation();
                    sh.borrow_mut()
                        .launch_shell_overlay(ShellApp::NotificationCenter, cx);
                }
            })
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(14.0))
                    .text_color(rgb(p.text))
                    .whitespace_nowrap()
                    .child(SharedString::from(time_text)),
            );
        if show_date {
            clock_box = clock_box.child(
                div()
                    .text_size(px(10.0))
                    .line_height(px(12.0))
                    .text_color(rgb(p.subtext))
                    .whitespace_nowrap()
                    .child(SharedString::from(date_text)),
            );
        }
        right_tray = right_tray.child(clock_box);

        let _ = cx;
        bar = bar.child(left_cluster).child(center).child(right_tray);
        bar
    }

    fn render_vertical(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut st = self.shared.borrow_mut();
        let p = st.palette();
        let pos = st.settings.position;
        let is_top_anchor = pos.is_top();
        let menu_open = matches!(st.popover, PopoverMode::RenkuMenu { .. });
        let tray = st.tray;
        let bar_w = st.bar_rect.w;
        let bar_h = st.bar_rect.h;
        let replicant_metrics = st.replicants;
        let show_seconds = st.settings.show_seconds;
        let date_text = st
            .catalog
            .format_short_date(tray.weekday_sun0, tray.day, tray.month);
        let time_text = if show_seconds {
            format!("{:02}:{:02}:{:02}", tray.hour, tray.minute, tray.second)
        } else {
            format!("{:02}:{:02}", tray.hour, tray.minute)
        };

        let pinned_items: Vec<(usize, PinnedSlot, Option<Arc<RenderImage>>)> = st
            .pinned_slots
            .clone()
            .into_iter()
            .enumerate()
            .map(|(i, slot)| {
                let ic = st.icon_for(&slot.app.path, &slot.app.signature);
                (i, slot, ic)
            })
            .collect();
        let running_items: Vec<(usize, RunningAppEntry, Option<Arc<RenderImage>>)> = st
            .running_apps
            .clone()
            .into_iter()
            .enumerate()
            .map(|(i, app)| {
                let ic = st.icon_for(&app.path, &app.signature);
                (i, app, ic)
            })
            .collect();
        let total_pins = pinned_items.len();
        drop(st);

        let menu_anchor_y = if is_top_anchor { 8.0 } else { (bar_h - 44.0).max(8.0) };
        let header = div()
            .w_full()
            .h(px(40.0))
            .px(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .id("db-v-menu-btn")
                    .cursor_pointer()
                    .h(px(30.0))
                    .px(px(7.0))
                    .rounded(px(6.0))
                    .bg(rgba(if menu_open {
                        p.btn_active_rgba
                    } else {
                        0x0000_0000
                    }))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .on_mouse_down(MouseButton::Left, {
                        let sh = self.shared.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            sh.borrow_mut().toggle_renku_menu(
                                ScreenRect::new(8.0, menu_anchor_y, 170.0, 32.0),
                                cx,
                            );
                        }
                    })
                    .child(
                        img(deskbar_icon_image(DeskbarIcon::RenkuLeaf, 18, p.text))
                            .w(px(18.0))
                            .h(px(18.0)),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(rgb(p.text))
                            .whitespace_nowrap()
                            .child("RenkuOS"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        div()
                            .id("db-v-spot-btn")
                            .cursor_pointer()
                            .w(px(26.0))
                            .h(px(26.0))
                            .rounded(px(5.0))
                            .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_mouse_down(MouseButton::Left, {
                                let sh = self.shared.clone();
                                move |_, _, cx| {
                                    cx.stop_propagation();
                                    sh.borrow_mut()
                                        .launch_shell_overlay(ShellApp::Spotlight, cx);
                                }
                            })
                            .child(
                                img(deskbar_icon_image(DeskbarIcon::Spotlight, 14, p.text))
                                    .w(px(14.0))
                                    .h(px(14.0)),
                            ),
                    )
                    .child(
                        div()
                            .id("db-v-mc-btn")
                            .cursor_pointer()
                            .w(px(26.0))
                            .h(px(26.0))
                            .rounded(px(5.0))
                            .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_mouse_down(MouseButton::Left, {
                                let sh = self.shared.clone();
                                move |_, _, cx| {
                                    cx.stop_propagation();
                                    sh.borrow_mut()
                                        .launch_shell_overlay(ShellApp::MissionControl, cx);
                                }
                            })
                            .child(
                                img(deskbar_icon_image(DeskbarIcon::MissionControl, 14, p.text))
                                    .w(px(14.0))
                                    .h(px(14.0)),
                            ),
                    ),
            );

        // Native Haiku BShelf Replicant Tray ("Status") slot + Clock/Date strip
        let tray_frame_v =
            compute_tray_frame_vertical(bar_w, bar_h, pos, replicant_metrics.content_h);
        let status_tray_h = vertical_status_tray_height(
            tray_frame_v.map_or(0.0, |tf| tf.h),
        );
        let mut status_tray = div()
            .w_full()
            .px(px(10.0))
            .py(px(VERTICAL_STATUS_PADDING_Y))
            .border_t_1()
            .border_b_1()
            .border_color(rgb(p.divider))
            .flex()
            .flex_col()
            .gap(px(VERTICAL_STATUS_GAP_Y));

        if let Some(tf) = tray_frame_v {
            status_tray = status_tray.child(
                div()
                    .id("db-replicant-slot-v")
                    .w_full()
                    .h(px(tf.h))
                    .flex_shrink_0(),
            );
        }

        status_tray = status_tray.child(
            div()
                .id("db-v-clock-row")
                .cursor_pointer()
                .w_full()
                .h(px(VERTICAL_CLOCK_ROW_HEIGHT))
                .rounded(px(4.0))
                .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .on_mouse_down(MouseButton::Left, {
                    let sh = self.shared.clone();
                    move |_, _, cx| {
                        cx.stop_propagation();
                        sh.borrow_mut()
                            .launch_shell_overlay(ShellApp::NotificationCenter, cx);
                    }
                })
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(rgb(p.text))
                        .whitespace_nowrap()
                        .child(SharedString::from(time_text)),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgb(p.subtext))
                        .whitespace_nowrap()
                        .child(SharedString::from(date_text)),
                ),
        );

        // Pinned Apps 4-column grid inside the vertical rail
        let pin_rows = total_pins.div_ceil(4).max(1) as f32;
        let pin_grid_h = pin_rows * 38.0 + (pin_rows - 1.0) * 4.0 + 16.0;
        let pin_base_y = if is_top_anchor {
            VERTICAL_HEADER_HEIGHT + status_tray_h + 8.0
        } else {
            (bar_h - VERTICAL_HEADER_HEIGHT - status_tray_h - pin_grid_h + 8.0).max(8.0)
        };
        let mut pin_grid = div()
            .w_full()
            .px(px(8.0))
            .py(px(8.0))
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(4.0));

        for (idx, slot, icon_opt) in pinned_items {
            let row = idx / 4;
            let anchor_rect = ScreenRect::new(8.0, pin_base_y + (row as f32) * 42.0, 172.0, 38.0);
            let slot_click = slot.clone();
            let slot_rclick = slot.clone();
            let slot_hover = slot.clone();

            let mut tile = div()
                .id(("db-pin-v", idx))
                .cursor_pointer()
                .relative()
                .w(px(39.0))
                .h(px(38.0))
                .rounded(px(7.0))
                .bg(rgba(if slot.active {
                    p.btn_active_rgba
                } else {
                    0x0000_0000
                }))
                .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                .flex()
                .items_center()
                .justify_center()
                .on_hover({
                    let sh = self.shared.clone();
                    move |hovering: &bool, window, cx| {
                        let mut st = sh.borrow_mut();
                        if *hovering && slot_hover.running && st.settings.show_window_previews {
                            let mp = window.mouse_position();
                            let resolved_anchor = reconcile_anchor_with_pointer(
                                anchor_rect,
                                f32::from(mp.x),
                                f32::from(mp.y),
                            );
                            let anchor = PreviewAnchor {
                                signature: slot_hover.app.signature.clone(),
                                path: slot_hover.app.path.clone(),
                                app_name: slot_hover.app.display_name.clone(),
                                is_pinned: true,
                                team_ids: slot_hover.team_ids.clone(),
                                anchor_local: resolved_anchor,
                            };
                            st.manual_preview_lock = false;
                            if let HoverTransition::Open(a) = st.hover_ctrl.on_icon_enter(anchor) {
                                st.open_preview_popover(a, cx);
                            }
                        } else if *hovering {
                            st.hover_ctrl.on_icon_leave();
                        } else {
                            st.hover_ctrl.on_icon_leave_for(
                                &slot_hover.app.signature,
                                &slot_hover.app.path,
                            );
                        }
                    }
                })
                .on_mouse_down(MouseButton::Left, {
                    let sh = self.shared.clone();
                    move |_, _, cx| {
                        cx.stop_propagation();
                        sh.borrow_mut().activate_or_launch_app(
                            &slot_click.app.path,
                            &slot_click.app.signature,
                            &slot_click.team_ids,
                            cx,
                        );
                    }
                })
                .on_mouse_down(MouseButton::Right, {
                    let sh = self.shared.clone();
                    move |_, _, cx| {
                        cx.stop_propagation();
                        sh.borrow_mut().open_context_menu(
                            ContextMenuTarget {
                                signature: slot_rclick.app.signature.clone(),
                                path: slot_rclick.app.path.clone(),
                                name: slot_rclick.app.display_name.clone(),
                                is_pinned: true,
                                pinned_index: Some(idx),
                                pinned_total: total_pins,
                                running: slot_rclick.running,
                                team_ids: slot_rclick.team_ids.clone(),
                                anchor_local: anchor_rect,
                            },
                            cx,
                        );
                    }
                });

            if let Some(ic) = icon_opt {
                tile = tile.child(img(ImageSource::Render(ic)).w(px(24.0)).h(px(24.0)));
            }
            if slot.running {
                let col = if slot.active {
                    HAIKU_GOLD_HEX
                } else {
                    RENKU_BLUE_HEX
                };
                tile = tile.child(
                    div()
                        .absolute()
                        .bottom(px(2.0))
                        .w(px(if slot.active { 14.0 } else { 7.0 }))
                        .h(px(3.0))
                        .rounded(px(2.0))
                        .bg(rgb(col)),
                );
            }
            pin_grid = pin_grid.child(tile);
        }

        let has_running = !running_items.is_empty();
        let run_base_y = if is_top_anchor {
            pin_base_y + (total_pins.div_ceil(4) as f32) * 42.0 + 18.0
        } else {
            10.0
        };
        let mut running_col = div()
            .flex_1()
            .w_full()
            .px(px(6.0))
            .py(px(4.0))
            .flex()
            .flex_col()
            .gap(px(3.0))
            .overflow_hidden();

        for (idx, app, icon_opt) in running_items {
            let anchor_rect = ScreenRect::new(6.0, run_base_y + (idx as f32) * 34.0, 174.0, 30.0);
            let app_click = app.clone();
            let app_rclick = app.clone();
            let app_hover = app.clone();

            let mut row = div()
                .id(("db-run-v", idx))
                .cursor_pointer()
                .w_full()
                .h(px(30.0))
                .px(px(8.0))
                .rounded(px(5.0))
                .bg(rgba(if app.active {
                    p.btn_active_rgba
                } else {
                    p.pill_bg_rgba
                }))
                .border_1()
                .border_color(if app.active {
                    rgba(rgb_alpha(HAIKU_GOLD_HEX, 0.90))
                } else {
                    rgba(p.pill_border_rgba)
                })
                .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(7.0))
                .on_hover({
                    let sh = self.shared.clone();
                    move |hovering: &bool, window, cx| {
                        let mut st = sh.borrow_mut();
                        if *hovering && st.settings.show_window_previews {
                            let mp = window.mouse_position();
                            let resolved_anchor = reconcile_anchor_with_pointer(
                                anchor_rect,
                                f32::from(mp.x),
                                f32::from(mp.y),
                            );
                            let anchor = PreviewAnchor {
                                signature: app_hover.signature.clone(),
                                path: app_hover.path.clone(),
                                app_name: app_hover.name.clone(),
                                is_pinned: false,
                                team_ids: app_hover.team_ids.clone(),
                                anchor_local: resolved_anchor,
                            };
                            st.manual_preview_lock = false;
                            if let HoverTransition::Open(a) = st.hover_ctrl.on_icon_enter(anchor) {
                                st.open_preview_popover(a, cx);
                            }
                        } else {
                            st.hover_ctrl.on_icon_leave_for(
                                &app_hover.signature,
                                &app_hover.path,
                            );
                        }
                    }
                })
                .on_mouse_down(MouseButton::Left, {
                    let sh = self.shared.clone();
                    move |_, _, cx| {
                        cx.stop_propagation();
                        sh.borrow_mut().activate_or_launch_app(
                            &app_click.path,
                            &app_click.signature,
                            &app_click.team_ids,
                            cx,
                        );
                    }
                })
                .on_mouse_down(MouseButton::Right, {
                    let sh = self.shared.clone();
                    move |_, _, cx| {
                        cx.stop_propagation();
                        sh.borrow_mut().open_context_menu(
                            ContextMenuTarget {
                                signature: app_rclick.signature.clone(),
                                path: app_rclick.path.clone(),
                                name: app_rclick.name.clone(),
                                is_pinned: false,
                                pinned_index: None,
                                pinned_total: total_pins,
                                running: true,
                                team_ids: app_rclick.team_ids.clone(),
                                anchor_local: anchor_rect,
                            },
                            cx,
                        );
                    }
                });

            if let Some(ic) = icon_opt {
                row = row.child(
                    img(ImageSource::Render(ic))
                        .w(px(16.0))
                        .h(px(16.0))
                        .flex_shrink_0(),
                );
            }
            row = row.child(
                div()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(12.0))
                    .text_color(rgb(p.text))
                    .child(SharedString::from(app.name)),
            );
            running_col = running_col.child(row);
        }

        let _ = cx;
        let mut rail = div()
            .id("renku-deskbar-v")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(rgb(p.bar_bg))
            .when(pos.is_left(), |d| {
                d.border_r_1().border_color(rgb(p.bar_border))
            })
            .when(pos.is_right(), |d| {
                d.border_l_1().border_color(rgb(p.bar_border))
            })
            .when(pos.is_top(), |d| {
                d.border_b_1().border_color(rgb(p.bar_border))
            })
            .when(!pos.is_top(), |d| {
                d.border_t_1().border_color(rgb(p.bar_border)).justify_end()
            })
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, {
                let sh = self.shared.clone();
                move |_, _, cx| {
                    let mut st = sh.borrow_mut();
                    if st.is_popover_open() {
                        let _ = st.hover_ctrl.dismiss();
                        st.hide_popover(cx);
                    }
                }
            })
            .on_hover({
                let sh = self.shared.clone();
                move |hovering: &bool, _, _| {
                    if !*hovering {
                        sh.borrow_mut().hover_ctrl.on_icon_leave();
                    }
                }
            });

        if is_top_anchor {
            rail = rail.child(header).child(status_tray).child(pin_grid);
            if has_running {
                rail = rail
                    .child(div().w_full().h(px(1.0)).bg(rgb(p.divider)))
                    .child(running_col);
            }
        } else {
            if has_running {
                rail = rail
                    .child(running_col)
                    .child(div().w_full().h(px(1.0)).bg(rgb(p.divider)));
            }
            rail = rail.child(pin_grid).child(status_tray).child(header);
        }
        rail
    }
}

impl Render for DeskbarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let horizontal = self.shared.borrow().settings.position.is_horizontal();
        if horizontal {
            self.render_horizontal(cx).into_any_element()
        } else {
            self.render_vertical(cx).into_any_element()
        }
    }
}

/// Reusable floating GPUI Popover Window hosting:
/// 1. Concept C Live Roll-Over Window Previews
/// 2. RenkuOS App Menu (with 6-Position visual switcher)
/// 3. Right-Click Pin / Unpin / Reorder / Quit Context Menu
struct PopoverView {
    shared: Rc<RefCell<SharedState>>,
    focus_handle: FocusHandle,
}

impl PopoverView {
    fn new(shared: Rc<RefCell<SharedState>>, cx: &mut Context<Self>) -> Self {
        Self {
            shared,
            focus_handle: cx.focus_handle(),
        }
    }

    fn render_window_preview(&self, content: PreviewContent) -> gpui::AnyElement {
        let st = self.shared.borrow();
        let p = st.palette();
        let tr_new = st.catalog.tr("New Window").to_string();
        let tr_pin_label = if content.anchor.is_pinned {
            st.catalog.tr("Unpin").to_string()
        } else {
            st.catalog.tr("Pin to Deskbar").to_string()
        };
        let tr_empty = st.catalog.tr("No open windows").to_string();
        drop(st);

        let mut cards_row = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(PREVIEW_CARD_GAP));

        if content.windows.is_empty() {
            cards_row = cards_row.child(
                div()
                    .py(px(10.0))
                    .text_size(px(12.0))
                    .text_color(rgb(p.subtext))
                    .child(SharedString::from(tr_empty)),
            );
        } else {
            for (idx, wcard) in content.windows.iter().enumerate() {
                let tok = wcard.info.token;
                let ws_mask = wcard.info.workspaces;
                let is_active = wcard.info.is_active;
                let tab_bg = if is_active {
                    HAIKU_GOLD_HEX
                } else {
                    p.card_tab_inactive_bg
                };
                let tab_fg = if is_active {
                    0x12161C
                } else {
                    p.card_tab_inactive_fg
                };
                let title = truncate_title(
                    if wcard.info.title.trim().is_empty() {
                        &content.anchor.app_name
                    } else {
                        &wcard.info.title
                    },
                    25,
                );

                let thumb_body: gpui::AnyElement = if let Some(img_ref) = wcard.thumbnail.clone() {
                    img(ImageSource::Render(img_ref))
                        .w_full()
                        .h_full()
                        .into_any_element()
                } else {
                    div()
                        .w_full()
                        .h_full()
                        .bg(rgb(p.card_bg))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.0))
                        .text_color(rgb(p.subtext))
                        .child(SharedString::from(title.clone()))
                        .into_any_element()
                };

                let card = div()
                    .id(("db-prev-card", idx))
                    .cursor_pointer()
                    .w(px(PREVIEW_CARD_W))
                    .h(px(PREVIEW_CARD_H))
                    .rounded(px(7.0))
                    .bg(rgb(p.card_bg))
                    .border_1()
                    .border_color(rgb(if is_active {
                        HAIKU_GOLD_HEX
                    } else {
                        p.card_border
                    }))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, {
                        let sh = self.shared.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            bridge::focus_window(tok, ws_mask);
                            let mut s = sh.borrow_mut();
                            let _ = s.hover_ctrl.dismiss();
                            s.hide_popover(cx);
                        }
                    })
                    // Authentic Haiku/Concept C window title bar + close button
                    .child(
                        div()
                            .w_full()
                            .h(px(24.0))
                            .px(px(8.0))
                            .bg(rgb(tab_bg))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(11.5))
                                    .text_color(rgb(tab_fg))
                                    .child(SharedString::from(title)),
                            )
                            .child(
                                div()
                                    .id(("db-prev-close", idx))
                                    .cursor_pointer()
                                    .w(px(16.0))
                                    .h(px(16.0))
                                    .rounded(px(4.0))
                                    .hover(|s| s.bg(rgba(rgb_alpha(RUBY_BADGE_HEX, 0.85))))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .on_mouse_down(MouseButton::Left, {
                                        let sh = self.shared.clone();
                                        let anchor_clone = content.anchor.clone();
                                        move |_, _, cx| {
                                            cx.stop_propagation();
                                            bridge::close_window(tok);
                                            let mut s = sh.borrow_mut();
                                            s.refresh_teams();
                                            s.open_preview_popover(anchor_clone.clone(), cx);
                                        }
                                    })
                                    .child(
                                        img(deskbar_icon_image(DeskbarIcon::Close, 10, tab_fg))
                                            .w(px(10.0))
                                            .h(px(10.0)),
                                    ),
                            ),
                    )
                    .child(div().flex_1().w_full().overflow_hidden().child(thumb_body));

                cards_row = cards_row.child(card);
            }
        }

        let anchor_new = content.anchor.clone();
        let anchor_pin = content.anchor.clone();
        let footer = div()
            .w_full()
            .pt(px(8.0))
            .mt(px(4.0))
            .border_t_1()
            .border_color(rgb(p.footer_sep))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(14.0))
            .child(
                div()
                    .id("db-prev-new-win")
                    .cursor_pointer()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .text_size(px(12.0))
                    .text_color(rgb(p.text))
                    .on_mouse_down(MouseButton::Left, {
                        let sh = self.shared.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            if !anchor_new.path.is_empty() {
                                let _ = bridge::launch_path(&anchor_new.path);
                            } else if !anchor_new.signature.is_empty() {
                                let _ = bridge::launch_signature(&anchor_new.signature);
                            }
                            let mut s = sh.borrow_mut();
                            let _ = s.hover_ctrl.dismiss();
                            s.hide_popover(cx);
                        }
                    })
                    .child(SharedString::from(tr_new)),
            )
            .child(div().w(px(3.0)).h(px(3.0)).rounded(px(2.0)).bg(rgb(p.subtext)))
            .child(
                div()
                    .id("db-prev-toggle-pin")
                    .cursor_pointer()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .text_size(px(12.0))
                    .text_color(rgb(p.text))
                    .on_mouse_down(MouseButton::Left, {
                        let sh = self.shared.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            let mut s = sh.borrow_mut();
                            if anchor_pin.is_pinned {
                                s.pinned_store
                                    .unpin(&anchor_pin.signature, &anchor_pin.path);
                            } else {
                                s.pinned_store.pin(PinnedApp {
                                    signature: anchor_pin.signature.clone(),
                                    path: anchor_pin.path.clone(),
                                    display_name: anchor_pin.app_name.clone(),
                                });
                            }
                            s.save_pins();
                            s.refresh_teams();
                            let _ = s.hover_ctrl.dismiss();
                            s.hide_popover(cx);
                        }
                    })
                    .child(SharedString::from(tr_pin_label)),
            );

        div()
            .id("db-preview-popover")
            .size_full()
            .p(px(PREVIEW_PADDING))
            .bg(rgb(p.popover_bg))
            .border_1()
            .border_color(rgb(p.popover_border))
            .flex()
            .flex_col()
            .justify_between()
            .on_hover({
                let sh = self.shared.clone();
                move |hovering: &bool, _, _| {
                    sh.borrow_mut().hover_ctrl.on_popover_hover(*hovering);
                }
            })
            .child(cards_row)
            .child(footer)
            .into_any_element()
    }

    fn build_menu_pane(
        &self,
        pane: &PreparedMenuPane,
        section: MenuSection,
        pane_tag: usize,
        interactive: bool,
        p: Palette,
        labels: &MenuPaneLabels,
    ) -> gpui::AnyElement {
        let mut pane_col = div()
            .flex_1()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden();

        if let Some(title) = &pane.folder_title {
            let mut back_row = div()
                .id(("db-menu-back", pane_tag))
                .w_full()
                .h(px(28.0))
                .px(px(6.0))
                .rounded(px(5.0))
                .bg(rgba(p.pill_bg_rgba))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(
                    img(deskbar_icon_image(DeskbarIcon::ChevronLeft, 14, p.text))
                        .w(px(14.0))
                        .h(px(14.0))
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(12.5))
                        .text_color(rgb(p.text))
                        .child(SharedString::from(title.clone())),
                )
                .child(
                    div()
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(rgba(p.btn_hover_rgba))
                        .text_size(px(10.0))
                        .text_color(rgb(p.subtext))
                        .flex_shrink_0()
                        .child(SharedString::from(pane.total_entries.to_string())),
                );

            if interactive {
                let sh_back = self.shared.clone();
                back_row = back_row
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        sh_back.borrow_mut().close_menu_folder(section, cx);
                    });
            }

            pane_col = pane_col.child(
                div()
                    .w_full()
                    .pb(px(4.0))
                    .mb(px(4.0))
                    .border_b_1()
                    .border_color(rgb(p.footer_sep))
                    .flex_shrink_0()
                    .child(back_row),
            );
        }

        let mut list_col = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .overflow_hidden();

        if pane.rows.is_empty() {
            list_col = list_col.child(
                div()
                    .flex_1()
                    .w_full()
                    .py(px(24.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(rgb(p.subtext))
                    .child(SharedString::from(labels.empty_folder.clone())),
            );
        } else {
            for (idx, (entry, icon_opt, is_pinned)) in pane.rows.iter().enumerate() {
                let row_id = pane_tag * 1000 + idx;
                let mut row = div()
                    .id(("db-menu-entry", row_id))
                    .w_full()
                    .h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(5.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0));

                if entry.is_folder {
                    if interactive {
                        let folder_name = entry.name.clone();
                        let sh = self.shared.clone();
                        row = row
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                sh.borrow_mut().open_menu_folder(
                                    section,
                                    folder_name.clone(),
                                    None,
                                    cx,
                                );
                            });
                    }
                    let folder_icon = if let Some(ic) = icon_opt {
                        img(ImageSource::Render(ic.clone()))
                            .w(px(18.0))
                            .h(px(18.0))
                            .flex_shrink_0()
                    } else {
                        img(deskbar_icon_image(DeskbarIcon::Folder, 18, HAIKU_GOLD_HEX))
                            .w(px(18.0))
                            .h(px(18.0))
                            .flex_shrink_0()
                    };
                    row = row
                        .child(folder_icon)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(12.0))
                                .text_color(rgb(p.text))
                                .child(SharedString::from(entry.name.clone())),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.0))
                                .flex_shrink_0()
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(rgb(p.subtext))
                                        .child(SharedString::from(
                                            entry.children.len().to_string(),
                                        )),
                                )
                                .child(
                                    img(deskbar_icon_image(
                                        DeskbarIcon::ChevronRight,
                                        12,
                                        p.subtext,
                                    ))
                                    .w(px(12.0))
                                    .h(px(12.0)),
                                ),
                        );
                } else {
                    if interactive {
                        let path = entry.path.clone();
                        let sh = self.shared.clone();
                        row = row
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                let _ = bridge::launch_path(&path);
                                sh.borrow_mut().hide_popover(cx);
                            });
                    }
                    if let Some(ic) = icon_opt {
                        row = row.child(
                            img(ImageSource::Render(ic.clone()))
                                .w(px(18.0))
                                .h(px(18.0))
                                .flex_shrink_0(),
                        );
                    }
                    let is_pinned = *is_pinned;
                    let mut pin_btn = div()
                        .id(("db-menu-pin", row_id))
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .bg(rgba(if is_pinned {
                            rgb_alpha(RENKU_BLUE_HEX, 0.16)
                        } else {
                            0x0000_0000
                        }))
                        .text_size(px(10.0))
                        .text_color(rgb(if is_pinned {
                            RENKU_BLUE_HEX
                        } else {
                            p.subtext
                        }))
                        .flex_shrink_0()
                        .child(SharedString::from(if is_pinned {
                            labels.unpin_short.clone()
                        } else {
                            labels.pin_short.clone()
                        }));

                    if interactive {
                        let path_pin = entry.path.clone();
                        let name_pin = entry.name.clone();
                        let sh_pin = self.shared.clone();
                        pin_btn = pin_btn
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(p.btn_active_rgba)))
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                let mut s = sh_pin.borrow_mut();
                                if is_pinned {
                                    s.pinned_store.unpin("", &path_pin);
                                } else {
                                    let (sig, nm) = bridge::inspect_app_path(&path_pin)
                                        .unwrap_or_else(|| (String::new(), name_pin.clone()));
                                    s.pinned_store.pin(PinnedApp {
                                        signature: sig,
                                        path: path_pin.clone(),
                                        display_name: nm,
                                    });
                                }
                                s.save_pins();
                                s.refresh_teams();
                                s.notify_both(cx);
                            });
                    }

                    row = row
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(12.0))
                                .text_color(rgb(p.text))
                                .child(SharedString::from(entry.name.clone())),
                        )
                        .child(pin_btn);
                }

                list_col = list_col.child(row);
            }
        }

        let max_scroll = pane.max_scroll;
        let mut scroll_wrap = div()
            .id(("db-menu-scroll-body", pane_tag))
            .flex_1()
            .w_full()
            .flex()
            .flex_row()
            .gap(px(4.0))
            .overflow_hidden()
            .child(list_col);

        if interactive {
            let sh = self.shared.clone();
            scroll_wrap = scroll_wrap.on_scroll(move |ev: &ScrollEvent, _, cx| {
                let dy = match ev.delta {
                    ScrollDelta::Lines(delta) => delta.y,
                    ScrollDelta::Pixels(delta) => f32::from(delta.y) / 24.0,
                };
                let mut s = sh.borrow_mut();
                let cur = s.menu_nav.scroll_offset();
                let next = if dy < -0.1 {
                    (cur + 2).min(max_scroll)
                } else if dy > 0.1 {
                    cur.saturating_sub(2)
                } else {
                    cur
                };
                if next != cur {
                    s.menu_nav.set_scroll_offset(next);
                    s.notify_popover(cx);
                }
            });
        }

        if pane.total_entries > pane.visible_rows {
            let track_h = if pane.folder_title.is_some() {
                282.0f32
            } else {
                316.0f32
            };
            let thumb_h = ((pane.visible_rows as f32 / pane.total_entries as f32) * track_h)
                .clamp(28.0, track_h);
            let frac = if max_scroll > 0 {
                pane.scroll_offset as f32 / max_scroll as f32
            } else {
                0.0
            };
            let thumb_top = frac * (track_h - thumb_h);
            scroll_wrap = scroll_wrap.child(
                div()
                    .relative()
                    .w(px(5.0))
                    .h(px(track_h))
                    .rounded(px(3.0))
                    .bg(rgba(p.btn_hover_rgba))
                    .flex_shrink_0()
                    .child(
                        div()
                            .absolute()
                            .top(px(thumb_top))
                            .left(px(0.0))
                            .w(px(5.0))
                            .h(px(thumb_h))
                            .rounded(px(3.0))
                            .bg(rgb(p.subtext)),
                    ),
            );
        }

        pane_col.child(scroll_wrap).into_any_element()
    }

    fn render_renku_menu(
        &self,
        section: MenuSection,
        anchor_local: ScreenRect,
        window: &mut Window,
    ) -> gpui::AnyElement {
        let mut st = self.shared.borrow_mut();
        let p = st.palette();
        let cur_pos = st.settings.position;
        let always_on_top = st.settings.always_on_top;
        let show_previews = st.settings.show_window_previews;
        let tr_apps = st.catalog.tr("Applications").to_string();
        let tr_prefs = st.catalog.tr("Preferences").to_string();
        let tr_pos = st.catalog.tr("Position").to_string();
        let tr_aot = st.catalog.tr("Always on top").to_string();
        let tr_prev = st.catalog.tr("Window previews").to_string();
        let tr_restart = st.catalog.tr("Restart").to_string();
        let tr_shutdown = st.catalog.tr("Shut Down").to_string();
        let pane_labels = MenuPaneLabels {
            pin_short: st.catalog.tr("Pin").to_string(),
            unpin_short: st.catalog.tr("Unpin").to_string(),
            empty_folder: st.catalog.tr("Empty folder").to_string(),
        };
        let pos_labels: Vec<(DeskbarPosition, String)> = DeskbarPosition::ALL
            .iter()
            .map(|&pos| (pos, st.catalog.tr(pos.label_key()).to_string()))
            .collect();

        let pinned_paths: Vec<String> = st
            .pinned_store
            .apps()
            .iter()
            .map(|a| a.path.clone())
            .collect();

        let mut active_pane: Option<PreparedMenuPane> = None;
        let mut slide_render: Option<(renku_deskbar::menu::MenuSlidePose, PreparedMenuPane)> = None;
        let mut request_next_frame = false;

        if section != MenuSection::Position {
            let current_snap = st.snapshot_active_menu_pane(section);
            let prepared = st.prepare_menu_pane(&current_snap, &pinned_paths);
            st.menu_nav.set_scroll_offset(prepared.scroll_offset);
            active_pane = Some(prepared);

            let mut clear_slide = false;
            if let Some(anim) = st.menu_slide.clone() {
                let u = anim.frozen_progress.unwrap_or_else(|| {
                    anim.started_at.elapsed().as_secs_f32() / MENU_SLIDE_DURATION_SECS
                });
                let pose = eval_menu_slide(anim.direction, u, MENU_PANE_WIDTH);
                if pose.finished && anim.frozen_progress.is_none() {
                    clear_slide = true;
                } else {
                    let out_pane = st.prepare_menu_pane(&anim.outgoing, &pinned_paths);
                    slide_render = Some((pose, out_pane));
                    if anim.frozen_progress.is_none() {
                        request_next_frame = true;
                    }
                }
            }
            if clear_slide {
                st.menu_slide = None;
            }
        }
        drop(st);

        if request_next_frame {
            window.request_animation_frame();
        }

        let make_tab = |id: &'static str, label: String, tab: MenuSection| {
            let active = section == tab;
            let sh = self.shared.clone();
            div()
                .id(id)
                .cursor_pointer()
                .flex_1()
                .h(px(26.0))
                .rounded(px(5.0))
                .bg(if active {
                    rgba(rgb_alpha(RENKU_BLUE_HEX, 0.92))
                } else {
                    rgba(p.btn_hover_rgba)
                })
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.5))
                .text_color(rgb(if active { 0xFFFFFF } else { p.text }))
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    let mut s = sh.borrow_mut();
                    s.reset_menu_navigation();
                    s.popover = PopoverMode::RenkuMenu {
                        section: tab,
                        anchor_local,
                    };
                    s.notify_popover(cx);
                })
                .child(SharedString::from(label))
        };

        let tabs = div()
            .w_full()
            .flex()
            .flex_row()
            .gap(px(5.0))
            .child(make_tab("db-menu-tab-apps", tr_apps, MenuSection::Applications))
            .child(make_tab("db-menu-tab-prefs", tr_prefs, MenuSection::Preferences))
            .child(make_tab("db-menu-tab-pos", tr_pos, MenuSection::Position));

        let mut body = div()
            .flex_1()
            .w_full()
            .py(px(6.0))
            .flex()
            .flex_col()
            .gap(px(3.0))
            .overflow_hidden();

        if section == MenuSection::Position {
            // 6-Position visual switcher grid + Deskbar toggles
            let mut pos_grid = div()
                .w_full()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(6.0));
            for (pos, label) in pos_labels {
                let selected = pos == cur_pos;
                let sh = self.shared.clone();
                pos_grid = pos_grid.child(
                    div()
                        .id(("db-pos-opt", pos.to_haiku_location() as usize))
                        .cursor_pointer()
                        .w(px(146.0))
                        .h(px(42.0))
                        .px(px(10.0))
                        .rounded(px(6.0))
                        .bg(rgba(if selected {
                            p.btn_active_rgba
                        } else {
                            p.pill_bg_rgba
                        }))
                        .border_1()
                        .border_color(rgb(if selected {
                            HAIKU_GOLD_HEX
                        } else {
                            p.card_border
                        }))
                        .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            sh.borrow_mut().set_position(pos, true, cx);
                        })
                        .child(
                            img(deskbar_icon_image(
                                DeskbarIcon::PositionGlyph(pos),
                                20,
                                p.text,
                            ))
                            .w(px(20.0))
                            .h(px(20.0)),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(rgb(p.text))
                                .child(SharedString::from(label)),
                        ),
                );
            }
            body = body.child(pos_grid);

            // Inline Deskbar behavior toggles
            let make_toggle = |id: &'static str, label: String, checked: bool, on_click: Box<dyn Fn(&mut App)>| {
                div()
                    .id(id)
                    .cursor_pointer()
                    .w_full()
                    .h(px(32.0))
                    .px(px(10.0))
                    .mt(px(4.0))
                    .rounded(px(6.0))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        on_click(cx);
                    })
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb(p.text))
                            .child(SharedString::from(label)),
                    )
                    .child(
                        div()
                            .w(px(30.0))
                            .h(px(16.0))
                            .rounded(px(8.0))
                            .bg(rgb(if checked { RENKU_BLUE_HEX } else { p.dim_icon }))
                            .flex()
                            .items_center()
                            .px(px(2.0))
                            .when(checked, |d| d.justify_end())
                            .child(div().w(px(12.0)).h(px(12.0)).rounded(px(6.0)).bg(rgb(0xFFFFFF))),
                    )
            };

            let sh_aot = self.shared.clone();
            let sh_prev = self.shared.clone();
            body = body
                .child(make_toggle(
                    "db-tog-aot",
                    tr_aot,
                    always_on_top,
                    Box::new(move |cx| {
                        let next = !sh_aot.borrow().settings.always_on_top;
                        sh_aot.borrow_mut().set_always_on_top(next, cx);
                    }),
                ))
                .child(make_toggle(
                    "db-tog-previews",
                    tr_prev,
                    show_previews,
                    Box::new(move |cx| {
                        let mut s = sh_prev.borrow_mut();
                        s.settings.show_window_previews = !s.settings.show_window_previews;
                        s.save_settings();
                        s.notify_popover(cx);
                    }),
                ));
        } else if let Some(in_pane) = active_pane {
            let incoming_el = self.build_menu_pane(&in_pane, section, 0, true, p, &pane_labels);
            if let Some((pose, out_pane)) = slide_render {
                let outgoing_el =
                    self.build_menu_pane(&out_pane, section, 1, false, p, &pane_labels);
                body = body.child(
                    div()
                        .relative()
                        .flex_1()
                        .w_full()
                        .overflow_hidden()
                        .child(
                            div()
                                .absolute()
                                .top(px(0.0))
                                .bottom(px(0.0))
                                .left(px(pose.outgoing_x))
                                .w_full()
                                .opacity(pose.outgoing_alpha)
                                .flex()
                                .flex_col()
                                .child(outgoing_el),
                        )
                        .child(
                            div()
                                .absolute()
                                .top(px(0.0))
                                .bottom(px(0.0))
                                .left(px(pose.incoming_x))
                                .w_full()
                                .opacity(pose.incoming_alpha)
                                .flex()
                                .flex_col()
                                .child(incoming_el),
                        ),
                );
            } else {
                body = body.child(incoming_el);
            }
        }

        // Bottom power bar
        let footer = div()
            .w_full()
            .pt(px(8.0))
            .border_t_1()
            .border_color(rgb(p.footer_sep))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .id("db-menu-restart")
                    .cursor_pointer()
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .on_mouse_down(MouseButton::Left, {
                        let sh = self.shared.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            sh.borrow_mut().hide_popover(cx);
                            bridge::system_power(true);
                        }
                    })
                    .child(
                        img(deskbar_icon_image(DeskbarIcon::Restart, 14, p.text))
                            .w(px(14.0))
                            .h(px(14.0)),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(p.text))
                            .child(SharedString::from(tr_restart)),
                    ),
            )
            .child(
                div()
                    .id("db-menu-shutdown")
                    .cursor_pointer()
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .hover(|s| s.bg(rgba(rgb_alpha(RUBY_BADGE_HEX, 0.22))))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .on_mouse_down(MouseButton::Left, {
                        let sh = self.shared.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            sh.borrow_mut().hide_popover(cx);
                            bridge::system_power(false);
                        }
                    })
                    .child(
                        img(deskbar_icon_image(DeskbarIcon::Power, 14, RUBY_BADGE_HEX))
                            .w(px(14.0))
                            .h(px(14.0)),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(p.text))
                            .child(SharedString::from(tr_shutdown)),
                    ),
            );

        div()
            .id("db-renku-menu-pop")
            .size_full()
            .p(px(10.0))
            .bg(rgb(p.popover_bg))
            .border_1()
            .border_color(rgb(p.popover_border))
            .flex()
            .flex_col()
            .justify_between()
            .child(tabs)
            .child(body)
            .child(footer)
            .into_any_element()
    }

    fn render_context_menu(&self, target: ContextMenuTarget) -> gpui::AnyElement {
        let st = self.shared.borrow();
        let p = st.palette();
        let tr_open = st.catalog.tr("Open").to_string();
        let tr_new = st.catalog.tr("New Window").to_string();
        let tr_pin = if target.is_pinned {
            st.catalog.tr("Unpin").to_string()
        } else {
            st.catalog.tr("Pin to Deskbar").to_string()
        };
        let tr_earlier = st.catalog.tr("Move Earlier").to_string();
        let tr_later = st.catalog.tr("Move Later").to_string();
        let tr_quit = st.catalog.tr("Quit").to_string();
        drop(st);

        let make_row = |id: &'static str, label: String, danger: bool, action: Box<dyn Fn(&mut App)>| {
            div()
                .id(id)
                .cursor_pointer()
                .w_full()
                .h(px(28.0))
                .px(px(10.0))
                .rounded(px(5.0))
                .hover(|s| {
                    s.bg(rgba(if danger {
                        rgb_alpha(RUBY_BADGE_HEX, 0.22)
                    } else {
                        p.btn_hover_rgba
                    }))
                })
                .flex()
                .items_center()
                .text_size(px(12.0))
                .text_color(rgb(if danger { RUBY_BADGE_HEX } else { p.text }))
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    action(cx);
                })
                .child(SharedString::from(label))
        };

        let mut col = div()
            .id("db-ctx-menu")
            .size_full()
            .p(px(8.0))
            .bg(rgb(p.popover_bg))
            .border_1()
            .border_color(rgb(p.popover_border))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .px(px(10.0))
                    .pb(px(5.0))
                    .mb(px(3.0))
                    .border_b_1()
                    .border_color(rgb(p.footer_sep))
                    .text_size(px(12.0))
                    .text_color(rgb(p.subtext))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(SharedString::from(target.name.clone())),
            );

        // Open / Focus
        let sh1 = self.shared.clone();
        let t1 = target.clone();
        col = col.child(make_row(
            "db-ctx-open",
            tr_open,
            false,
            Box::new(move |cx| {
                sh1.borrow_mut()
                    .activate_or_launch_app(&t1.path, &t1.signature, &t1.team_ids, cx);
            }),
        ));

        // New Window
        let sh2 = self.shared.clone();
        let t2 = target.clone();
        col = col.child(make_row(
            "db-ctx-new",
            tr_new,
            false,
            Box::new(move |cx| {
                if !t2.path.is_empty() {
                    let _ = bridge::launch_path(&t2.path);
                } else if !t2.signature.is_empty() {
                    let _ = bridge::launch_signature(&t2.signature);
                }
                sh2.borrow_mut().hide_popover(cx);
            }),
        ));

        // Pin / Unpin
        let sh3 = self.shared.clone();
        let t3 = target.clone();
        col = col.child(make_row(
            "db-ctx-pin",
            tr_pin,
            false,
            Box::new(move |cx| {
                let mut s = sh3.borrow_mut();
                if t3.is_pinned {
                    s.pinned_store.unpin(&t3.signature, &t3.path);
                } else {
                    s.pinned_store.pin(PinnedApp {
                        signature: t3.signature.clone(),
                        path: t3.path.clone(),
                        display_name: t3.name.clone(),
                    });
                }
                s.save_pins();
                s.refresh_teams();
                s.hide_popover(cx);
            }),
        ));

        // Reorder actions for pinned items
        if let Some(idx) = target.pinned_index {
            if idx > 0 {
                let sh_e = self.shared.clone();
                let te = target.clone();
                col = col.child(make_row(
                    "db-ctx-earlier",
                    tr_earlier,
                    false,
                    Box::new(move |cx| {
                        let mut s = sh_e.borrow_mut();
                        s.pinned_store.shift_app(&te.signature, &te.path, -1);
                        s.save_pins();
                        s.refresh_teams();
                        s.hide_popover(cx);
                    }),
                ));
            }
            if idx + 1 < target.pinned_total {
                let sh_l = self.shared.clone();
                let tl = target.clone();
                col = col.child(make_row(
                    "db-ctx-later",
                    tr_later,
                    false,
                    Box::new(move |cx| {
                        let mut s = sh_l.borrow_mut();
                        s.pinned_store.shift_app(&tl.signature, &tl.path, 1);
                        s.save_pins();
                        s.refresh_teams();
                        s.hide_popover(cx);
                    }),
                ));
            }
        }

        if target.running {
            let sh_q = self.shared.clone();
            let teams = target.team_ids.clone();
            col = col.child(make_row(
                "db-ctx-quit",
                tr_quit,
                true,
                Box::new(move |cx| {
                    for &tid in &teams {
                        bridge::quit_team(tid);
                    }
                    let mut s = sh_q.borrow_mut();
                    s.refresh_teams();
                    s.hide_popover(cx);
                }),
            ));
        }

        col.into_any_element()
    }
}

impl Render for PopoverView {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let stale: Vec<Arc<RenderImage>> = {
            let mut s = self.shared.borrow_mut();
            std::mem::take(&mut s.stale_preview_images)
        };
        for img in stale {
            let _ = window.drop_image(img);
        }
        let mode = self.shared.borrow().popover.clone();
        let sh_esc = self.shared.clone();
        let content: gpui::AnyElement = match mode {
            PopoverMode::Hidden => div().size_full().into_any_element(),
            PopoverMode::WindowPreview(c) => self.render_window_preview(c),
            PopoverMode::RenkuMenu {
                section,
                anchor_local,
            } => self.render_renku_menu(section, anchor_local, window),
            PopoverMode::AppContext(target) => self.render_context_menu(target),
        };
        div()
            .id("db-popover-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .on_key_down(move |ev: &KeyDownEvent, _, cx| {
                match ev.keystroke.key.as_str() {
                    "escape" => {
                        let mut s = sh_esc.borrow_mut();
                        let _ = s.hover_ctrl.dismiss();
                        s.hide_popover(cx);
                    }
                    "backspace" | "left" => {
                        let mut s = sh_esc.borrow_mut();
                        if let PopoverMode::RenkuMenu { section, .. } = s.popover
                            && section != MenuSection::Position
                        {
                            s.close_menu_folder(section, cx);
                        }
                    }
                    _ => {}
                }
            })
            .child(content)
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let replace_flag = args.iter().any(|a| a == "--replace");
    let preview_flag = args.iter().any(|a| a == "--preview");
    let mode = resolve_launch_mode(
        replace_flag,
        preview_flag,
        bridge::is_legacy_deskbar_running(),
    );
    if mode == LaunchMode::ReplaceExisting && !bridge::stop_existing_deskbar() {
        eprintln!(
            "[RenkuDeskbar] warning: existing application/x-vnd.Be-TSKB did not stop in time; falling back to --preview"
        );
    }
    let preview_mode = mode == LaunchMode::Preview
        || (mode == LaunchMode::ReplaceExisting && bridge::is_legacy_deskbar_running());

    let pos_override = args
        .iter()
        .position(|a| a == "--position")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| DeskbarPosition::parse(s));
    let force_dark = args
        .iter()
        .position(|a| a == "--appearance")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| match v.to_ascii_lowercase().as_str() {
            "dark" => Some(true),
            "light" => Some(false),
            _ => None,
        });
    let locale_override = args
        .iter()
        .position(|a| a == "--locale")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let open_preview_app = args
        .iter()
        .position(|a| a == "--open-preview")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let open_menu_start: Option<(MenuSection, Vec<String>)> =
        args.iter().find_map(|a| parse_open_menu_arg(a));
    let menu_slide_progress: Option<f32> = args
        .iter()
        .position(|a| a == "--menu-slide-progress")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse::<f32>().ok())
        .map(|v| v.clamp(0.0, 1.0));

    let _guard = acquire_instance(pid_file_path(preview_mode)).ok();

    let signature = if preview_mode {
        "application/x-vnd.RenkuOS-Deskbar"
    } else {
        "application/x-vnd.Be-TSKB"
    };
    let platform =
        RenkuPlatform::new_software(signature).expect("failed to initialize RenkuPlatform");
    let platform_for_run = platform.clone();

    let app = Application::with_platform(platform);
    app.run(move |cx: &mut App| {
        let settings_path = DeskbarSettings::default_path();
        let mut settings = DeskbarSettings::load(&settings_path);
        if let Some(p) = pos_override {
            settings.position = p;
        }
        let pinned_path = PinnedStore::default_path();
        let pinned_store = PinnedStore::load_or_default(&pinned_path);

        let screen = bridge::query_screen();
        let mut tray = TrayStatus::default();
        bridge::refresh_local_clock(&mut tray);
        let live_teams = bridge::list_running_teams();
        let (pinned_slots, running_apps) = merge_pinned_and_running(&pinned_store, &live_teams);
        let bar_rect = compute_bar_rect_with_tray_height(
            screen.bounds,
            settings.position,
            settings.expanded,
            pinned_slots.len(),
            running_apps.len(),
            0.0,
        );
        let catalog = match &locale_override {
            Some(l) => Catalog::for_locale(l),
            None => Catalog::from_system_locale(),
        };

        bridge::start_watcher();
        bridge::install_deskbar_ipc(settings.position, settings.expanded, settings.always_on_top);

        // Window 0: Main Concept B Deskbar (all workspaces, accept-first-click, non-draggable,
        // native compositor drop shadow)
        let bar_flags = deskbar_bar_flags(settings.always_on_top);
        platform_for_run.set_next_window_flags(bar_flags);
        let bar_opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(bar_rect.x), px(bar_rect.y)),
                size(px(bar_rect.w), px(bar_rect.h)),
            ))),
            titlebar: None,
            focus: false,
            show: true,
            kind: WindowKind::Normal,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        };

        // Window 1: Pre-warmed Reusable Floating Popover (starts hidden -> 0% idle CPU!,
        // native compositor drop shadow)
        let pop_flags = deskbar_popover_flags();
        let pop_opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(100.0), px(100.0)),
                size(px(260.0), px(200.0)),
            ))),
            titlebar: None,
            focus: false,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        };

        cx.spawn(async move |cx| {
            let shared_slot: Rc<RefCell<Option<Rc<RefCell<SharedState>>>>> =
                Rc::new(RefCell::new(None));
            let shared_slot_for_bar = shared_slot.clone();
            let platform_for_bar = platform_for_run.clone();

            // Open Window 0 (Deskbar Bar)
            platform_for_run.set_next_window_flags(bar_flags);
            let bar_task = cx.update(|cx| {
                cx.open_window(bar_opts, move |window, cx| {
                    // Placeholder popover handle populated right after Window 1 opens
                    let placeholder_shared = Rc::new(RefCell::new(SharedState {
                        platform: platform_for_bar.clone(),
                        bar_handle: window.window_handle(),
                        popover_handle: window.window_handle(),
                        bar_entity: None,
                        popover_entity: None,
                        settings,
                        settings_path,
                        pinned_store,
                        pinned_path,
                        pinned_slots,
                        running_apps,
                        screen,
                        bar_rect,
                        popover_rect: None,
                        last_mouse_buttons: 0,
                        tray,
                        replicants: ReplicantTrayMetrics::default(),
                        last_tray_config: None,
                        force_dark,
                        catalog,
                        icon_cache: HashMap::new(),
                        stale_preview_images: Vec::new(),
                        menu_apps: Vec::new(),
                        menu_prefs: Vec::new(),
                        menu_nav: MenuFolderNav::default(),
                        menu_slide: None,
                        hover_ctrl: HoverPreviewController::new(),
                        manual_preview_lock: false,
                        popover: PopoverMode::Hidden,
                        pin_drag: None,
                        last_tick: Instant::now(),
                        last_clock_refresh: Instant::now(),
                        last_apps_refresh: Instant::now(),
                    }));
                    *shared_slot_for_bar.borrow_mut() = Some(placeholder_shared.clone());
                    cx.new(|cx| DeskbarView::new(placeholder_shared, window, cx))
                })
            });
            let bar_handle = bar_task.await.expect("failed to open Deskbar bar window");
            platform_for_run.set_window_title(bar_handle.into(), "Deskbar");
            let shared = shared_slot
                .borrow()
                .as_ref()
                .expect("Deskbar shared state initialized")
                .clone();

            {
                let st = shared.borrow();
                let p = st.palette();
                let vertical = st.settings.position.is_vertical();
                let init_w = if vertical {
                    (st.bar_rect.w - 21.0).max(64.0)
                } else {
                    1.0
                };
                let init_h = if vertical {
                    renku_deskbar::replicants::VERTICAL_ROW_HEIGHT
                } else {
                    HORIZONTAL_TRAY_HEIGHT
                };
                bridge::init_replicant_tray(
                    0.0,
                    0.0,
                    init_w,
                    init_h,
                    p.bar_bg,
                    p.text,
                    vertical,
                    !preview_mode,
                );
            }

            cx.update(|cx| {
                if let Ok(ent) = bar_handle.entity(cx) {
                    shared.borrow_mut().bar_entity = Some(ent);
                }
            });

            // Open Window 1 (Reusable Floating Popover — hidden immediately before Frame 1)
            let shared_for_pop = shared.clone();
            let platform_for_pop = platform_for_run.clone();
            platform_for_run.set_next_window_flags(pop_flags);
            let pop_task = cx.update(|cx| {
                cx.open_window(pop_opts, move |window, cx| {
                    let pop_any = window.window_handle();
                    platform_for_pop.set_window_visible(pop_any, false);
                    shared_for_pop.borrow_mut().popover_handle = pop_any;
                    cx.new(|cx| PopoverView::new(shared_for_pop.clone(), cx))
                })
            });
            let pop_handle = pop_task
                .await
                .expect("failed to open Deskbar popover window");

            cx.update(|cx| {
                if let Ok(ent) = pop_handle.entity(cx) {
                    shared.borrow_mut().popover_entity = Some(ent);
                }

                // Optional deterministic audit/preview startup hooks (`--open-preview` / `--open-menu`)
                if let Some(target_name) = open_preview_app {
                    let mut st = shared.borrow_mut();
                    let target_lower = target_name.to_ascii_lowercase();
                    let mut found_anchor: Option<PreviewAnchor> = None;
                    for (idx, slot) in st.pinned_slots.iter().enumerate() {
                        if slot.running
                            && (target_lower == "any"
                                || slot
                                    .app
                                    .display_name
                                    .to_ascii_lowercase()
                                    .contains(&target_lower))
                        {
                            let anchor_local = if st.settings.position.is_horizontal() {
                                ScreenRect::new(199.0 + (idx as f32) * 42.0, 3.0, 38.0, 38.0)
                            } else {
                                ScreenRect::new(8.0, 108.0 + ((idx / 4) as f32) * 42.0, 172.0, 38.0)
                            };
                            found_anchor = Some(PreviewAnchor {
                                signature: slot.app.signature.clone(),
                                path: slot.app.path.clone(),
                                app_name: slot.app.display_name.clone(),
                                is_pinned: true,
                                team_ids: slot.team_ids.clone(),
                                anchor_local,
                            });
                            break;
                        }
                    }
                    if found_anchor.is_none() {
                        let pin_count = st.pinned_slots.len();
                        for (idx, app) in st.running_apps.iter().enumerate() {
                            if target_lower == "any"
                                || app.name.to_ascii_lowercase().contains(&target_lower)
                            {
                                let anchor_local = if st.settings.position.is_horizontal() {
                                    ScreenRect::new(
                                        199.0
                                            + (pin_count as f32) * 42.0
                                            + 14.0
                                            + (idx as f32) * 140.0,
                                        5.0,
                                        134.0,
                                        34.0,
                                    )
                                } else {
                                    ScreenRect::new(6.0, 190.0 + (idx as f32) * 34.0, 174.0, 30.0)
                                };
                                found_anchor = Some(PreviewAnchor {
                                    signature: app.signature.clone(),
                                    path: app.path.clone(),
                                    app_name: app.name.clone(),
                                    is_pinned: false,
                                    team_ids: app.team_ids.clone(),
                                    anchor_local,
                                });
                                break;
                            }
                        }
                    }
                    if let Some(a) = found_anchor {
                        st.manual_preview_lock = true;
                        st.hover_ctrl.force_open(a.clone());
                        st.open_preview_popover(a, cx);
                    }
                } else if let Some((start_section, folder_path)) = open_menu_start {
                    let mut st = shared.borrow_mut();
                    st.toggle_renku_menu(ScreenRect::new(8.0, 4.0, 104.0, 36.0), cx);
                    if let PopoverMode::RenkuMenu {
                        ref mut section, ..
                    } = st.popover
                    {
                        *section = start_section;
                    }
                    let last_idx = folder_path.len().saturating_sub(1);
                    for (idx, seg) in folder_path.into_iter().enumerate() {
                        if idx == last_idx && menu_slide_progress.is_some() {
                            st.open_menu_folder(start_section, seg, menu_slide_progress, cx);
                        } else {
                            st.menu_nav.enter_folder(seg);
                        }
                    }
                    st.notify_both(cx);
                }
            });
        })
        .detach();
    });

    // Note: `app.run(...)` drops RenkuPlatform & shuts down BApplication before
    // returning, so never call app_server APIs (`keep_window_previews`) after it!
    bridge::stop_watcher();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deskbar_and_popover_enable_native_compositor_shadows() {
        let on_top = deskbar_bar_flags(true);
        assert!(on_top.uses_bordered_shadow_look());
        assert_ne!(on_top.0 & WindowFlags::DESKBAR.0, 0);
        assert_ne!(on_top.0 & WindowFlags::FLOATING.0, 0);
        assert_ne!(on_top.0 & WindowFlags::AVOID_FOCUS.0, 0);
        assert_ne!(on_top.0 & WindowFlags::SHADOW.0, 0);

        let normal = deskbar_bar_flags(false);
        assert!(normal.uses_bordered_shadow_look());
        assert_ne!(normal.0 & WindowFlags::DESKBAR.0, 0);
        assert_eq!(normal.0 & WindowFlags::FLOATING.0, 0);
        assert_ne!(normal.0 & WindowFlags::AVOID_FOCUS.0, 0);
        assert_ne!(normal.0 & WindowFlags::SHADOW.0, 0);

        let pop = deskbar_popover_flags();
        assert!(pop.uses_bordered_shadow_look());
        assert_ne!(pop.0 & WindowFlags::FLOATING.0, 0);
        assert_ne!(pop.0 & WindowFlags::ALL_WORKSPACES.0, 0);
        assert_ne!(pop.0 & WindowFlags::AVOID_FOCUS.0, 0);
        assert_ne!(pop.0 & WindowFlags::SHADOW.0, 0);
    }

    #[test]
    fn shell_apps_match_installed_renku_binary_names_and_signatures() {
        assert_eq!(ShellApp::Spotlight.binary_name(), "RenkuSpotLight");
        assert_eq!(ShellApp::MissionControl.binary_name(), "RenkuMissionControl");
        assert_eq!(ShellApp::ControlCenter.binary_name(), "RenkuControlCenter");
        assert_eq!(
            ShellApp::NotificationCenter.binary_name(),
            "RenkuNotificationCenter"
        );
        assert_eq!(
            ShellApp::MissionControl.signature(),
            "application/x-vnd.RenkuOS-MissionControl"
        );
    }

    #[test]
    fn launch_mode_replaces_existing_deskbar_only_when_explicitly_requested() {
        assert_eq!(resolve_launch_mode(false, false, true), LaunchMode::Preview);
        assert_eq!(resolve_launch_mode(false, false, false), LaunchMode::ClaimSystem);
        assert_eq!(resolve_launch_mode(true, false, true), LaunchMode::ReplaceExisting);
        assert_eq!(resolve_launch_mode(true, false, false), LaunchMode::ClaimSystem);
        assert_eq!(resolve_launch_mode(true, true, true), LaunchMode::Preview);
    }

    #[test]
    fn open_menu_arg_parses_sections_and_nested_folders() {
        assert_eq!(
            parse_open_menu_arg("--open-menu"),
            Some((MenuSection::Applications, vec![]))
        );
        assert_eq!(
            parse_open_menu_arg("--open-menu=preferences"),
            Some((MenuSection::Preferences, vec![]))
        );
        assert_eq!(
            parse_open_menu_arg("--open-menu=position"),
            Some((MenuSection::Position, vec![]))
        );
        assert_eq!(
            parse_open_menu_arg("--open-menu=folder:Linux"),
            Some((MenuSection::Applications, vec!["Linux".to_string()]))
        );
        assert_eq!(
            parse_open_menu_arg("--open-menu=folder:Linux/Sub"),
            Some((
                MenuSection::Applications,
                vec!["Linux".to_string(), "Sub".to_string()]
            ))
        );
        assert_eq!(parse_open_menu_arg("--other"), None);
    }
}
