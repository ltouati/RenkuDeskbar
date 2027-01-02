// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Single GPUI-owned authoritative state model (`DeskbarModel`) shared by
//! Window 0 (Deskbar) and Window 1 (Floating Popover).

use crate::types::{
    AppDropTarget, BoundedIconCache, ContextMenuTarget, MenuSlideAnim, Palette, PinDragState,
    PopoverMode, PreparedMenuPane, PreparedMenuRow, PreviewContent, PreviewWindowCard, ShellApp,
    bgra_to_render_image,
};
use gpui::{AnyWindowHandle, AppContext, Context, RenderImage};
use gpui_renku::RenkuPlatform;
use renku_deskbar::bridge::{self, DeskbarIpcCommand, ScreenInfo, TrayStatus};
use renku_deskbar::deskbar_anim::{LaunchBounceTracker, app_anim_key};
use renku_deskbar::edge_visibility::{EdgeVisibilityController, compute_auto_hide_frame};
use renku_deskbar::i18n::Catalog;
use renku_deskbar::live_preview::{
    LivePreviewWorker, live_preview_interval_ms, sampled_bgra_hash,
};
use renku_deskbar::menu::{
    MenuAppEntry, MenuFolderNav, MenuMetrics, MenuSection, MenuSlideDirection, RecentCategory,
    RecentItem, filter_menu_entries, is_unsafe_ui_char, load_system_applications,
    load_system_preferences,
};
use renku_deskbar::pinned::{
    PinnedApp, PinnedSlot, PinnedStore, RunningAppEntry, merge_pinned_and_running,
};
use renku_deskbar::position::{
    DeskbarPosition, DeskbarSettings, ScreenRect, compute_bar_rect_with_density,
    compute_popover_rect,
};
use renku_deskbar::preview::{
    AppClickAction, HoverPreviewController, HoverTransition, MAX_PREVIEW_WINDOWS_TOTAL,
    PointerPopoverAction, PreviewAnchor, compute_preview_popover_size_scaled,
    compute_tooltip_popover_size_scaled, decide_app_click_action, evaluate_global_pointer,
    preview_page_count, preview_page_slice, rect_contains,
};
use renku_deskbar::replicants::{
    ReplicantTrayMetrics, clock_box_width_scaled, compute_tray_frame_horizontal,
    compute_tray_frame_vertical,
};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_DROPPED_PATHS_PER_BATCH: usize = 16;

/// Selects the adaptive tick sleep duration (ms) for [`DeskbarView`]'s
/// background sync loop. Halves the idle wakeup floor from 250 ms (4 Hz) to
/// 500 ms (2 Hz) when seconds are hidden while keeping watcher events, IPC
/// commands, and live team updates responsive.
pub fn idle_tick_interval_ms(
    animating: bool,
    preview_open: bool,
    popover_or_hover_busy: bool,
    edge_active: bool,
    show_seconds: bool,
) -> u64 {
    if animating {
        16
    } else if preview_open {
        33
    } else if popover_or_hover_busy {
        40
    } else if edge_active {
        120
    } else if show_seconds {
        250
    } else {
        500
    }
}

/// Single GPUI-owned authoritative state model for both Window 0 (Deskbar) and
/// Window 1 (Floating Popover), eliminating `Rc<RefCell<...>>` and guaranteeing
/// every state mutation notifies observing views automatically.
pub struct DeskbarModel {
    pub platform: Rc<RenkuPlatform>,
    pub bar_handle: Option<AnyWindowHandle>,
    pub popover_handle: Option<AnyWindowHandle>,
    pub settings: DeskbarSettings,
    pub settings_path: std::path::PathBuf,
    pub pinned_store: PinnedStore,
    pub pinned_path: std::path::PathBuf,
    pub pinned_slots: Vec<PinnedSlot>,
    pub running_apps: Vec<RunningAppEntry>,
    pub screen: ScreenInfo,
    pub base_bar_rect: ScreenRect,
    pub bar_rect: ScreenRect,
    pub edge_ctrl: EdgeVisibilityController,
    pub popover_rect: Option<ScreenRect>,
    pub popover_opened_at: Instant,
    pub popover_focusable: bool,
    pub last_mouse_buttons: u32,
    pub tray: TrayStatus,
    pub workspace_current: i32,
    pub workspace_count: i32,
    pub replicants: ReplicantTrayMetrics,
    pub last_tray_config: Option<(ScreenRect, bool, u32, u32, bool)>,
    pub force_dark: Option<bool>,
    pub catalog: Catalog,
    pub icon_cache: BoundedIconCache,
    pub preview_session: bridge::PreviewCaptureSession,
    pub live_preview: LivePreviewWorker,
    pub preview_generation: u64,
    pub last_preview_refresh: Instant,
    pub stale_bar_images: Vec<Arc<RenderImage>>,
    pub stale_preview_images: Vec<Arc<RenderImage>>,
    pub menu_apps: Vec<MenuAppEntry>,
    pub menu_prefs: Vec<MenuAppEntry>,
    pub menu_recent: Vec<RecentItem>,
    pub menu_font_size: f32,
    pub menu_search: String,
    pub menu_selected_idx: usize,
    pub menu_keyboard_active: bool,
    pub menu_nav: MenuFolderNav,
    pub menu_slide: Option<MenuSlideAnim>,
    pub hover_ctrl: HoverPreviewController,
    pub manual_preview_lock: bool,
    pub popover: PopoverMode,
    pub pin_drag: Option<PinDragState>,
    pub launch_bounces: LaunchBounceTracker,
    pub vert_running_scroll: usize,
    pub overflow_scroll: usize,
    pub drop_targets: Vec<AppDropTarget>,
    pub last_tick: Instant,
    pub last_clock_refresh: Instant,
    pub last_apps_refresh: Instant,
}

impl DeskbarModel {
    pub fn palette(&self) -> Palette {
        let dark = self.force_dark.unwrap_or(self.tray.is_dark);
        Palette::for_mode(dark)
    }

    pub fn menu_metrics(&self) -> MenuMetrics {
        MenuMetrics::from_font_size(self.menu_font_size)
    }

    pub fn refresh_menu_font_size(&mut self) {
        self.menu_font_size = renku_kit::HaikuTheme::from_system().plain_font_size;
    }

    pub fn icon_for(&mut self, path: &str, signature: &str) -> Option<Arc<RenderImage>> {
        let key = app_anim_key(signature, path);
        if key.is_empty() {
            return None;
        }
        if let Some(cached) = self.icon_cache.get(&key) {
            return cached;
        }
        let img = bridge::load_app_icon_bgra(path, signature, 32)
            .and_then(|bytes| bgra_to_render_image(32, 32, bytes));
        if let Some(evicted) = self.icon_cache.insert(key, img.clone()) {
            self.stale_bar_images.push(evicted.clone());
            self.stale_preview_images.push(evicted);
        }
        img
    }

    pub fn icon_for_team(
        &mut self,
        custom_team: Option<i32>,
        custom_gen: u32,
        path: &str,
        signature: &str,
    ) -> Option<Arc<RenderImage>> {
        if let Some(team_id) = custom_team.filter(|&t| t > 0 && custom_gen > 0) {
            let key = format!("custom:{team_id}:{custom_gen}");
            if let Some(cached) = self.icon_cache.get(&key) {
                return cached;
            }
            if let Some(img) = bridge::load_team_custom_icon_bgra(team_id)
                .and_then(|bytes| bgra_to_render_image(32, 32, bytes))
            {
                if let Some(evicted) = self.icon_cache.insert(key, Some(img.clone())) {
                    self.stale_bar_images.push(evicted.clone());
                    self.stale_preview_images.push(evicted);
                }
                return Some(img);
            }
        }
        self.icon_for(path, signature)
    }

    pub fn apply_bar_window_rect(&mut self, next_rect: ScreenRect) -> bool {
        let pos_changed = (next_rect.x - self.bar_rect.x).abs() >= 1.0
            || (next_rect.y - self.bar_rect.y).abs() >= 1.0;
        let size_changed = (next_rect.w - self.bar_rect.w).abs() >= 1.0
            || (next_rect.h - self.bar_rect.h).abs() >= 1.0;
        if !pos_changed && !size_changed {
            return false;
        }
        self.bar_rect = next_rect;
        if size_changed {
            if let Some(bar_handle) = self.bar_handle {
                self.platform.set_window_frame(
                    bar_handle,
                    next_rect.x,
                    next_rect.y,
                    next_rect.w.round() as u32,
                    next_rect.h.round() as u32,
                );
            }
            if self.settings.auto_hide && self.edge_ctrl.reveal_eased() < 0.999 {
                bridge::move_deskbar_window(next_rect.x, next_rect.y);
            }
        } else {
            // Pure translation (Auto-Hide slide): move via native BWindow::MoveTo
            // so renku-window's full-frame screen clamp never pins Deskbar back on-screen (C-2).
            bridge::move_deskbar_window(next_rect.x, next_rect.y);
        }
        true
    }

    pub fn sync_ipc_state(&self) {
        bridge::update_deskbar_ipc_state(
            self.settings.position,
            self.settings.expanded,
            self.settings.always_on_top,
            self.settings.auto_raise,
            self.settings.auto_hide,
        );
    }

    pub fn is_same_preview_app(&self, signature: &str, path: &str) -> bool {
        matches!(
            &self.popover,
            PopoverMode::WindowPreview(c)
                if (!signature.is_empty()
                    && c.anchor.signature.eq_ignore_ascii_case(signature))
                    || (!path.is_empty() && c.anchor.path == path)
        )
    }

    pub fn recompute_bar_frame(&mut self) -> bool {
        let base_rect = compute_bar_rect_with_density(
            self.screen.bounds,
            self.settings.position,
            self.settings.density,
            self.settings.expanded,
            self.pinned_slots.len(),
            self.running_apps.len(),
            self.replicants.content_h,
        );
        self.base_bar_rect = base_rect;
        let visible_rect = if self.settings.auto_hide {
            compute_auto_hide_frame(
                base_rect,
                self.screen.bounds,
                self.settings.position,
                self.edge_ctrl.reveal_eased(),
            )
        } else {
            base_rect
        };
        self.apply_bar_window_rect(visible_rect)
    }

    pub fn refresh_workspaces(&mut self) -> bool {
        let (cur, cnt) = bridge::query_workspaces();
        let changed = cur != self.workspace_current || cnt != self.workspace_count;
        self.workspace_current = cur;
        self.workspace_count = cnt;
        changed
    }

    pub fn switch_workspace_delta(&mut self, delta: i32, cx: &mut Context<Self>) {
        if self.workspace_count <= 1 || delta == 0 {
            return;
        }
        let next = (self.workspace_current + delta).clamp(0, self.workspace_count - 1);
        if next != self.workspace_current {
            bridge::activate_workspace(next);
            self.workspace_current = next;
            cx.notify();
        }
    }

    pub fn sync_replicant_tray(&mut self) {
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
            let clock_w = clock_box_width_scaled(
                self.settings.show_date,
                self.settings.show_seconds,
                self.menu_font_size,
            );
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

    pub fn refresh_screen_if_changed(&mut self, cx: &mut Context<Self>) -> bool {
        let next = bridge::query_screen();
        let changed = (next.bounds.w - self.screen.bounds.w).abs() >= 1.0
            || (next.bounds.h - self.screen.bounds.h).abs() >= 1.0;
        if !changed {
            return false;
        }
        self.pin_drag = None;
        self.screen = next;
        self.hide_popover(cx);
        self.recompute_bar_frame();
        self.last_tray_config = None;
        self.sync_replicant_tray();
        true
    }

    pub fn refresh_replicants(&mut self) -> bool {
        let next = bridge::query_replicant_tray_metrics();
        let changed = next != self.replicants;
        self.replicants = next;
        if self.settings.position.is_vertical() {
            self.recompute_bar_frame();
        }
        self.sync_replicant_tray();
        changed
    }

    pub fn refresh_teams(&mut self) -> bool {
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

    pub fn refresh_clock_only(&mut self) -> bool {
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

    pub fn stash_preview_thumbnails(&mut self) {
        if let PopoverMode::WindowPreview(content) = &mut self.popover {
            for card in &mut content.windows {
                if let Some(img) = card.thumbnail.take() {
                    self.stale_preview_images.push(img);
                }
            }
        }
    }

    pub fn is_popover_open(&self) -> bool {
        !matches!(self.popover, PopoverMode::Hidden)
    }

    /// Returns whether the currently open popover should activate native OS
    /// keyboard focus so `Escape` and keyboard navigation reach Window 1.
    /// Passive hover tooltips and unclicked hover previews avoid stealing OS
    /// focus from the user's active application.
    pub fn popover_wants_os_focus(&self) -> bool {
        matches!(
            self.popover,
            PopoverMode::RenkuMenu { .. }
                | PopoverMode::AppContext(_)
                | PopoverMode::ClockContext
                | PopoverMode::OverflowApps { .. }
        ) || (matches!(self.popover, PopoverMode::WindowPreview(_)) && self.manual_preview_lock)
    }

    pub fn menu_has_active_selection(&self) -> bool {
        self.menu_keyboard_active || !self.menu_search.trim().is_empty()
    }

    pub fn update_pin_drag_move(
        &mut self,
        mx: f32,
        my: f32,
        hovered_idx: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.pin_drag.as_mut() else {
            return;
        };
        let mut changed = false;
        if !drag.active
            && (mx - drag.start_x).hypot(my - drag.start_y) >= crate::types::DRAG_THRESHOLD_PX
        {
            drag.active = true;
            changed = true;
            if self.is_popover_open() {
                let _ = self.hover_ctrl.dismiss();
                self.hide_popover(cx);
            }
        }
        if let Some(idx) = hovered_idx
            && let Some(drag) = self.pin_drag.as_mut()
            && drag.active
            && drag.over_idx != idx
        {
            drag.over_idx = idx;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    pub fn finish_pin_drag(&mut self, inside_bar: bool, cx: &mut Context<Self>) {
        let Some(drag) = self.pin_drag.take() else {
            return;
        };
        if drag.active {
            if let Some(current_from) = self.pinned_store.index_of(&drag.signature, &drag.path)
                && current_from != drag.over_idx
                && self.pinned_store.move_index(current_from, drag.over_idx)
            {
                self.commit_pin_mutation(false, cx);
            } else {
                cx.notify();
            }
        } else if inside_bar {
            self.handle_app_click(
                PreviewAnchor {
                    signature: drag.signature,
                    path: drag.path,
                    app_name: drag.display_name,
                    is_pinned: true,
                    team_ids: drag.team_ids,
                    anchor_local: drag.anchor_local,
                },
                cx,
            );
        } else {
            cx.notify();
        }
    }

    /// Clears a stuck `pin_drag` when the OS pointer reports no buttons held,
    /// guaranteeing Auto-Hide can never remain permanently blocked.
    pub fn reconcile_pin_drag_with_mouse_buttons(
        &mut self,
        screen_mouse: Option<(f32, f32, u32)>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.pin_drag.is_some()
            && let Some((_, _, buttons)) = screen_mouse
            && buttons == 0
        {
            self.pin_drag = None;
            cx.notify();
            return true;
        }
        false
    }

    pub fn active_preview_anchor_screen(&self) -> Option<ScreenRect> {
        let local = match &self.popover {
            PopoverMode::WindowPreview(c) => Some(c.anchor.anchor_local),
            PopoverMode::AppTooltip { anchor_local, .. } => Some(*anchor_local),
            _ => self.hover_ctrl.pending_anchor().map(|a| a.anchor_local),
        }?;
        Some(ScreenRect::new(
            self.bar_rect.x + local.x,
            self.bar_rect.y + local.y,
            local.w,
            local.h,
        ))
    }

    pub fn refresh_menus(&mut self) {
        self.menu_apps = load_system_applications();
        self.menu_prefs = load_system_preferences();
        self.menu_recent = bridge::list_recent_items();
    }

    pub fn reset_menu_navigation(&mut self) {
        self.menu_nav.reset();
        self.menu_slide = None;
        self.menu_search.clear();
        self.menu_selected_idx = 0;
        self.menu_keyboard_active = false;
    }

    /// Resolves `self.menu_selected_idx` directly against the complete active
    /// list (search hits, Recent items, or active folder) rather than the
    /// scrolled viewport slice, so mouse scrolling before pressing `Enter`
    /// never launches the wrong entry (`M-2`).
    pub fn resolve_selected_menu_row(&self, section: MenuSection) -> Option<(String, String, bool)> {
        if !self.menu_search.trim().is_empty() {
            let hits = filter_menu_entries(
                &self.menu_apps,
                &self.menu_prefs,
                &self.menu_recent,
                &self.menu_search,
                64,
            );
            let item = hits.get(self.menu_selected_idx)?;
            return Some((item.name.clone(), item.path.clone(), item.is_folder));
        }
        if section == MenuSection::Recent {
            let item = self.menu_recent.get(self.menu_selected_idx)?;
            return Some((item.name.clone(), item.path.clone(), false));
        }
        let entries = self.menu_nav.resolve(self.menu_root_for(section));
        let item = entries.get(self.menu_selected_idx)?;
        Some((item.name.clone(), item.path.clone(), item.is_folder))
    }

    fn menu_root_for(&self, section: MenuSection) -> &[MenuAppEntry] {
        match section {
            MenuSection::Applications => &self.menu_apps,
            MenuSection::Preferences => &self.menu_prefs,
            MenuSection::Recent | MenuSection::Position => &[],
        }
    }

    /// Prepares ONLY the visible rows that fit the live menu viewport height for
    /// the currently navigated folder or inline search results, avoiding deep clones at 60 FPS.
    pub fn prepare_active_menu_pane(&mut self, section: MenuSection) -> PreparedMenuPane {
        let mm = self.menu_metrics();
        let (_, menu_h) = mm.renku_menu_size(self.screen.bounds.w, self.screen.bounds.h);
        let search_active = !self.menu_search.trim().is_empty();
        if search_active {
            let visible_rows = mm.visible_menu_rows(menu_h, false);
            let hits = filter_menu_entries(
                &self.menu_apps,
                &self.menu_prefs,
                &self.menu_recent,
                &self.menu_search,
                64,
            );
            let total_entries = hits.len();
            let max_scroll = total_entries.saturating_sub(visible_rows);
            let scroll_offset = self.menu_nav.scroll_offset().min(max_scroll);
            let slice_meta: Vec<(String, String, bool, usize, bool, bool)> = hits
                .into_iter()
                .skip(scroll_offset)
                .take(visible_rows)
                .map(|e| {
                    let non_app_recent = self.menu_recent.iter().any(|r| {
                        r.path == e.path && r.category != RecentCategory::Application
                    });
                    let pinnable = !non_app_recent;
                    let is_pin = pinnable && self.is_menu_entry_pinned(&e);
                    (e.name, e.path, false, 0, is_pin, pinnable)
                })
                .collect();
            let rows = slice_meta
                .into_iter()
                .map(|(name, path, is_folder, child_count, is_pinned, pinnable)| {
                    let icon = self.icon_for(&path, "");
                    PreparedMenuRow {
                        name,
                        path,
                        is_folder,
                        child_count,
                        icon,
                        is_pinned,
                        pinnable,
                    }
                })
                .collect();
            return PreparedMenuPane {
                folder_title: None,
                total_entries,
                visible_rows,
                scroll_offset,
                max_scroll,
                rows,
            };
        }

        if section == MenuSection::Recent {
            let visible_rows = mm.visible_menu_rows(menu_h, false);
            let total_entries = self.menu_recent.len();
            let max_scroll = total_entries.saturating_sub(visible_rows);
            let scroll_offset = self.menu_nav.scroll_offset().min(max_scroll);
            let slice_meta: Vec<(String, String, bool, bool)> = self
                .menu_recent
                .iter()
                .skip(scroll_offset)
                .take(visible_rows)
                .map(|r| {
                    let pinnable = r.category == RecentCategory::Application;
                    let is_pin = pinnable && self.pinned_store.is_pinned("", &r.path);
                    (r.name.clone(), r.path.clone(), is_pin, pinnable)
                })
                .collect();
            let rows = slice_meta
                .into_iter()
                .map(|(name, path, is_pinned, pinnable)| {
                    let icon = self.icon_for(&path, "");
                    PreparedMenuRow {
                        name,
                        path,
                        is_folder: false,
                        child_count: 0,
                        icon,
                        is_pinned,
                        pinnable,
                    }
                })
                .collect();
            return PreparedMenuPane {
                folder_title: None,
                total_entries,
                visible_rows,
                scroll_offset,
                max_scroll,
                rows,
            };
        }

        let folder_title = self.menu_nav.current_folder().map(str::to_string);
        let visible_rows = mm.visible_menu_rows(menu_h, folder_title.is_some());
        let (total_entries, max_scroll, scroll_offset, slice_meta) = {
            let entries = self.menu_nav.resolve(self.menu_root_for(section));
            let total_entries = entries.len();
            let max_scroll = total_entries.saturating_sub(visible_rows);
            let scroll_offset = self.menu_nav.scroll_offset().min(max_scroll);
            let slice_meta: Vec<(String, String, bool, usize, bool)> = entries
                .iter()
                .skip(scroll_offset)
                .take(visible_rows)
                .map(|e| {
                    let is_pin = !e.is_folder && self.is_menu_entry_pinned(e);
                    (
                        e.name.clone(),
                        e.path.clone(),
                        e.is_folder,
                        e.children.len(),
                        is_pin,
                    )
                })
                .collect();
            (total_entries, max_scroll, scroll_offset, slice_meta)
        };
        let rows = slice_meta
            .into_iter()
            .map(|(name, path, is_folder, child_count, is_pinned)| {
                let icon = if is_folder {
                    None
                } else {
                    self.icon_for(&path, "")
                };
                PreparedMenuRow {
                    name,
                    path,
                    is_folder,
                    child_count,
                    icon,
                    is_pinned,
                    pinnable: !is_folder,
                }
            })
            .collect();
        PreparedMenuPane {
            folder_title,
            total_entries,
            visible_rows,
            scroll_offset,
            max_scroll,
            rows,
        }
    }

    fn is_menu_entry_pinned(&self, entry: &MenuAppEntry) -> bool {
        if self.pinned_store.is_pinned("", &entry.path) {
            return true;
        }
        // Fallback: match by display name when an overlay link resolves to a different path
        self.pinned_store
            .apps()
            .iter()
            .any(|a| !a.display_name.is_empty() && a.display_name.eq_ignore_ascii_case(&entry.name))
    }

    pub fn open_menu_folder(
        &mut self,
        section: MenuSection,
        folder_name: String,
        frozen_progress: Option<f32>,
        cx: &mut Context<Self>,
    ) {
        let outgoing = Arc::new(self.prepare_active_menu_pane(section));
        self.menu_nav.enter_folder(folder_name);
        self.menu_slide = Some(MenuSlideAnim {
            direction: MenuSlideDirection::ForwardLeft,
            started_at: Instant::now(),
            outgoing,
            frozen_progress,
        });
        cx.notify();
    }

    pub fn close_menu_folder(&mut self, section: MenuSection, cx: &mut Context<Self>) -> bool {
        if self.menu_nav.is_at_root() {
            return false;
        }
        let outgoing = Arc::new(self.prepare_active_menu_pane(section));
        self.menu_nav.go_back();
        self.menu_slide = Some(MenuSlideAnim {
            direction: MenuSlideDirection::BackRight,
            started_at: Instant::now(),
            outgoing,
            frozen_progress: None,
        });
        cx.notify();
        true
    }

    pub fn save_pins(&self) {
        if let Err(err) = self.pinned_store.save(&self.pinned_path) {
            eprintln!(
                "[RenkuDeskbar] failed to save pinned apps to {}: {err}",
                self.pinned_path.display()
            );
        }
    }

    pub fn save_settings(&self) {
        if let Err(err) = self.settings.save(&self.settings_path) {
            eprintln!(
                "[RenkuDeskbar] failed to save settings to {}: {err}",
                self.settings_path.display()
            );
        }
    }

    pub fn prune_launch_bounces(&mut self) {
        let live: std::collections::HashSet<String> = self
            .pinned_store
            .apps()
            .iter()
            .map(|a| app_anim_key(&a.signature, &a.path))
            .filter(|k| !k.is_empty())
            .collect();
        self.launch_bounces.prune_to_keys(&live);
    }

    /// Persists pinned-app changes, refreshes running/pinned reconciliation,
    /// optionally dismisses any open popover, and notifies BOTH Deskbar and
    /// Popover views cleanly.
    pub fn commit_pin_mutation(&mut self, close_popover: bool, cx: &mut Context<Self>) {
        self.save_pins();
        self.prune_launch_bounces();
        self.refresh_teams();
        if close_popover {
            let _ = self.hover_ctrl.dismiss();
            self.hide_popover(cx);
        }
        cx.notify();
    }

    pub fn set_position(&mut self, pos: DeskbarPosition, expanded: bool, cx: &mut Context<Self>) {
        self.pin_drag = None;
        self.vert_running_scroll = 0;
        self.settings.position = pos;
        self.settings.expanded = expanded;
        self.save_settings();
        self.sync_ipc_state();
        self.hide_popover(cx);
        self.edge_ctrl.reset_revealed();

        self.screen = bridge::query_screen();
        let _ = self.recompute_bar_frame();
        self.last_tray_config = None;
        self.sync_replicant_tray();
        cx.notify();
    }

    pub fn set_auto_hide(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.settings.auto_hide = enabled;
        self.save_settings();
        self.sync_ipc_state();
        if !enabled && self.edge_ctrl.reset_revealed() {
            let _ = self.recompute_bar_frame();
        }
        cx.notify();
    }

    pub fn set_auto_raise(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.settings.auto_raise = enabled;
        self.save_settings();
        self.sync_ipc_state();
        cx.notify();
    }

    pub fn set_always_on_top(&mut self, on_top: bool, cx: &mut Context<Self>) {
        self.settings.always_on_top = on_top;
        self.save_settings();
        self.sync_ipc_state();
        if let Some(bar_handle) = self.bar_handle {
            self.platform.set_window_always_on_top(bar_handle, on_top);
        }
        cx.notify();
    }

    /// Reloads `settings.json` and `pinned.json` from disk after an external
    /// edit (such as `RenkuDeskbar Preferences`) and applies position, layout,
    /// density, auto-hide/raise, clock, window-level, preview, and pinned-app
    /// changes live.
    pub fn reload_settings_from_disk(&mut self, cx: &mut Context<Self>) {
        let next_settings = DeskbarSettings::load(&self.settings_path);
        let next_pins = PinnedStore::load_or_default(&self.pinned_path);

        let geom_changed = next_settings.position != self.settings.position
            || next_settings.density != self.settings.density
            || next_settings.expanded != self.settings.expanded
            || next_settings.show_date != self.settings.show_date
            || next_settings.show_seconds != self.settings.show_seconds;
        let aot_changed = next_settings.always_on_top != self.settings.always_on_top;

        self.settings = next_settings;
        self.pinned_store = next_pins;
        self.prune_launch_bounces();
        self.pin_drag = None;
        if !self.settings.auto_hide {
            self.edge_ctrl.reset_revealed();
        }

        if !self.settings.show_window_previews
            && matches!(
                self.popover,
                PopoverMode::WindowPreview(_) | PopoverMode::AppTooltip { .. }
            )
        {
            let _ = self.hover_ctrl.dismiss();
            self.hide_popover(cx);
        }
        if geom_changed {
            self.hide_popover(cx);
        }

        self.refresh_teams();
        self.sync_ipc_state();
        if aot_changed && let Some(bar_handle) = self.bar_handle {
            self.platform
                .set_window_always_on_top(bar_handle, self.settings.always_on_top);
        }

        self.screen = bridge::query_screen();
        let _ = self.recompute_bar_frame();
        self.last_tray_config = None;
        self.sync_replicant_tray();
        cx.notify();
    }

    pub fn show_popover_at(&mut self, pop_rect: ScreenRect, cx: &mut Context<Self>) {
        let Some(pop_handle) = self.popover_handle else {
            return;
        };
        if self.settings.auto_hide && self.edge_ctrl.reset_revealed() {
            let _ = self.recompute_bar_frame();
        }
        self.popover_rect = Some(pop_rect);
        self.popover_opened_at = Instant::now();
        self.platform.set_window_frame(
            pop_handle,
            pop_rect.x,
            pop_rect.y,
            pop_rect.w.round() as u32,
            pop_rect.h.round() as u32,
        );
        self.platform.set_window_visible(pop_handle, true);
        let want_focusable = self.popover_wants_os_focus();
        if (want_focusable != self.popover_focusable || want_focusable)
            && bridge::set_popover_focusable(want_focusable)
        {
            self.popover_focusable = want_focusable;
        }
        cx.notify();
    }

    pub fn open_preview_popover(&mut self, anchor: PreviewAnchor, cx: &mut Context<Self>) {
        if self.popover_handle.is_none() {
            return;
        }
        self.preview_generation = self.preview_generation.wrapping_add(1);
        let _ = self.live_preview.drain_updates();

        // Compact tooltip for non-running pinned app icons (avoids empty box).
        if anchor.team_ids.is_empty() {
            self.refresh_menu_font_size();
            let (pw, ph) =
                compute_tooltip_popover_size_scaled(&anchor.app_name, self.menu_font_size);
            let pop_rect = compute_popover_rect(
                self.screen.bounds,
                self.base_bar_rect,
                self.settings.position,
                anchor.anchor_local,
                pw,
                ph,
            );
            self.stash_preview_thumbnails();
            self.popover = PopoverMode::AppTooltip {
                name: anchor.app_name,
                anchor_local: anchor.anchor_local,
            };
            self.show_popover_at(pop_rect, cx);
            return;
        }

        bridge::keep_window_previews(true);
        let (current_ws, workspace_count) = bridge::query_workspaces();
        self.workspace_current = current_ws;
        self.workspace_count = workspace_count;

        let wins = bridge::list_team_windows(&anchor.team_ids);
        let mut cards = Vec::with_capacity(wins.len().min(MAX_PREVIEW_WINDOWS_TOTAL));
        for (idx, w) in wins.into_iter().take(MAX_PREVIEW_WINDOWS_TOTAL).enumerate() {
            let (thumb, content_hash) = if idx < renku_deskbar::preview::MAX_PREVIEW_CARDS {
                match self.preview_session.capture_borrowed(w.token) {
                    Some((width, height, slice)) => {
                        let hash = sampled_bgra_hash(width, height, slice);
                        let img = bgra_to_render_image(width, height, slice.to_vec());
                        (img, hash)
                    }
                    None => (None, 0),
                }
            } else {
                (None, 0)
            };
            cards.push(PreviewWindowCard {
                info: w,
                thumbnail: thumb,
                content_hash,
            });
        }

        if cards.is_empty() && anchor.is_pinned {
            self.refresh_menu_font_size();
            let (pw, ph) =
                compute_tooltip_popover_size_scaled(&anchor.app_name, self.menu_font_size);
            let pop_rect = compute_popover_rect(
                self.screen.bounds,
                self.base_bar_rect,
                self.settings.position,
                anchor.anchor_local,
                pw,
                ph,
            );
            self.stash_preview_thumbnails();
            self.popover = PopoverMode::AppTooltip {
                name: anchor.app_name,
                anchor_local: anchor.anchor_local,
            };
            self.show_popover_at(pop_rect, cx);
            return;
        }

        let visible_on_page = preview_page_slice(cards.len(), 0).len();
        self.refresh_menu_font_size();
        let (pw, ph) = compute_preview_popover_size_scaled(
            visible_on_page,
            self.screen.bounds.w,
            self.menu_font_size,
        );
        let pop_rect = compute_popover_rect(
            self.screen.bounds,
            self.base_bar_rect,
            self.settings.position,
            anchor.anchor_local,
            pw,
            ph,
        );
        self.stash_preview_thumbnails();
        self.popover = PopoverMode::WindowPreview(PreviewContent {
            anchor,
            windows: cards,
            page: 0,
            current_ws,
            workspace_count,
        });
        self.last_preview_refresh = Instant::now();
        self.show_popover_at(pop_rect, cx);
    }

    pub fn set_preview_page(&mut self, next_page: usize, cx: &mut Context<Self>) {
        let mut next_rect: Option<ScreenRect> = None;
        if let PopoverMode::WindowPreview(content) = &mut self.popover {
            let total_pages = preview_page_count(content.windows.len());
            let clamped = next_page.min(total_pages.saturating_sub(1));
            if clamped == content.page {
                return;
            }
            content.page = clamped;
            let range = preview_page_slice(content.windows.len(), clamped);
            for card in &mut content.windows[range.clone()] {
                if card.thumbnail.is_none()
                    && let Some((width, height, slice)) =
                        self.preview_session.capture_borrowed(card.info.token)
                {
                    card.content_hash = sampled_bgra_hash(width, height, slice);
                    card.thumbnail = bgra_to_render_image(width, height, slice.to_vec());
                }
            }
            let (pw, ph) = compute_preview_popover_size_scaled(
                range.len(),
                self.screen.bounds.w,
                self.menu_font_size,
            );
            next_rect = Some(compute_popover_rect(
                self.screen.bounds,
                self.base_bar_rect,
                self.settings.position,
                content.anchor.anchor_local,
                pw,
                ph,
            ));
        }
        self.preview_generation = self.preview_generation.wrapping_add(1);
        let _ = self.live_preview.drain_updates();
        if let Some(rect) = next_rect {
            self.show_popover_at(rect, cx);
        } else {
            cx.notify();
        }
    }

    /// Drains changed frames from [`LivePreviewWorker`] into the visible page
    /// of the open preview popover and submits the next non-blocking capture
    /// batch on an adaptive cadence.
    fn tick_live_previews(&mut self, now: Instant) -> bool {
        let updates = self.live_preview.drain_updates();
        let PopoverMode::WindowPreview(content) = &mut self.popover else {
            return false;
        };
        if content.windows.is_empty() {
            return false;
        }
        let range = preview_page_slice(content.windows.len(), content.page);
        let expected_gen = self.preview_generation;
        let mut dirty = false;
        for upd in updates {
            if upd.generation != expected_gen {
                continue;
            }
            if let Some(card) = content.windows[range.clone()]
                .iter_mut()
                .find(|c| c.info.token == upd.token)
                && upd.hash != card.content_hash
                && let Some(new_img) =
                    bgra_to_render_image(upd.preview.width, upd.preview.height, upd.preview.bgra)
            {
                if let Some(old_img) = card.thumbnail.replace(new_img) {
                    self.stale_preview_images.push(old_img);
                }
                card.content_hash = upd.hash;
                dirty = true;
            }
        }

        let visible_slice = &content.windows[range];
        let interval = Duration::from_millis(live_preview_interval_ms(visible_slice.len()));
        if now.duration_since(self.last_preview_refresh) >= interval {
            let batch: Vec<(i32, u64)> = visible_slice
                .iter()
                .map(|c| (c.info.token, c.content_hash))
                .collect();
            if self.live_preview.try_submit(expected_gen, batch) {
                self.last_preview_refresh = now;
            }
        }
        dirty
    }

    /// Closes a window from the preview popover and optimistically removes its
    /// card immediately instead of re-querying `0 ms` later before `app_server`
    /// tears down the window.
    pub fn close_preview_window_card(&mut self, token: i32, cx: &mut Context<Self>) {
        bridge::close_window(token);
        let mut remaining_rect: Option<ScreenRect> = None;
        let mut should_hide = false;
        if let PopoverMode::WindowPreview(content) = &mut self.popover {
            let mut removed_imgs = Vec::new();
            content.windows.retain_mut(|card| {
                if card.info.token == token {
                    if let Some(img) = card.thumbnail.take() {
                        removed_imgs.push(img);
                    }
                    false
                } else {
                    true
                }
            });
            self.stale_preview_images.extend(removed_imgs);
            if content.windows.is_empty() {
                should_hide = true;
            } else {
                let total_pages = preview_page_count(content.windows.len());
                if content.page >= total_pages {
                    content.page = total_pages.saturating_sub(1);
                }
                let range = preview_page_slice(content.windows.len(), content.page);
                let (pw, ph) = compute_preview_popover_size_scaled(
                range.len(),
                self.screen.bounds.w,
                self.menu_font_size,
            );
                remaining_rect = Some(compute_popover_rect(
                    self.screen.bounds,
                    self.base_bar_rect,
                    self.settings.position,
                    content.anchor.anchor_local,
                    pw,
                    ph,
                ));
            }
        }
        if should_hide {
            let _ = self.hover_ctrl.dismiss();
            self.hide_popover(cx);
        } else if let Some(rect) = remaining_rect {
            self.show_popover_at(rect, cx);
        } else {
            cx.notify();
        }
    }

    pub fn toggle_renku_menu(&mut self, anchor_local: ScreenRect, cx: &mut Context<Self>) {
        self.pin_drag = None;
        if matches!(self.popover, PopoverMode::RenkuMenu { .. }) {
            self.hide_popover(cx);
            return;
        }
        if self.popover_handle.is_none() {
            return;
        }
        let _ = self.hover_ctrl.dismiss();
        self.stash_preview_thumbnails();
        self.refresh_menu_font_size();
        self.refresh_menus();
        self.reset_menu_navigation();
        let mm = self.menu_metrics();
        let (pw, ph) = mm.renku_menu_size(self.screen.bounds.w, self.screen.bounds.h);
        let pop_rect = compute_popover_rect(
            self.screen.bounds,
            self.base_bar_rect,
            self.settings.position,
            anchor_local,
            pw,
            ph,
        );
        self.popover = PopoverMode::RenkuMenu {
            section: MenuSection::Applications,
            anchor_local,
        };
        self.show_popover_at(pop_rect, cx);
    }

    pub fn open_clock_context_menu(&mut self, anchor_local: ScreenRect, cx: &mut Context<Self>) {
        self.pin_drag = None;
        if self.popover_handle.is_none() {
            return;
        }
        let _ = self.hover_ctrl.dismiss();
        self.stash_preview_thumbnails();
        self.refresh_menu_font_size();
        let (pw, ph) = self.menu_metrics().clock_menu_size();
        let pop_rect = compute_popover_rect(
            self.screen.bounds,
            self.base_bar_rect,
            self.settings.position,
            anchor_local,
            pw,
            ph,
        );
        self.popover = PopoverMode::ClockContext;
        self.show_popover_at(pop_rect, cx);
    }

    pub fn open_overflow_popover(
        &mut self,
        items: Vec<RunningAppEntry>,
        anchor_local: ScreenRect,
        cx: &mut Context<Self>,
    ) {
        self.pin_drag = None;
        if items.is_empty() || self.popover_handle.is_none() {
            return;
        }
        if matches!(self.popover, PopoverMode::OverflowApps { .. }) {
            self.hide_popover(cx);
            return;
        }
        let _ = self.hover_ctrl.dismiss();
        self.stash_preview_thumbnails();
        self.refresh_menu_font_size();
        self.overflow_scroll = 0;
        let has_scroll = items.len() > 10;
        let rows = items.len().min(10);
        let (pw, ph) = self.menu_metrics().overflow_menu_size(rows, has_scroll);
        let pop_rect = compute_popover_rect(
            self.screen.bounds,
            self.base_bar_rect,
            self.settings.position,
            anchor_local,
            pw,
            ph,
        );
        self.popover = PopoverMode::OverflowApps {
            items,
            anchor_local,
        };
        self.show_popover_at(pop_rect, cx);
    }

    pub fn open_context_menu(&mut self, target: ContextMenuTarget, cx: &mut Context<Self>) {
        self.pin_drag = None;
        if self.popover_handle.is_none() {
            return;
        }
        let _ = self.hover_ctrl.dismiss();
        self.stash_preview_thumbnails();
        self.refresh_menu_font_size();
        let rows = 3 + usize::from(target.is_pinned) * 2 + usize::from(target.running);
        let (pw, ph) = self.menu_metrics().app_context_menu_size(rows);
        let pop_rect = compute_popover_rect(
            self.screen.bounds,
            self.base_bar_rect,
            self.settings.position,
            target.anchor_local,
            pw,
            ph,
        );
        self.popover = PopoverMode::AppContext(target);
        self.show_popover_at(pop_rect, cx);
    }

    pub fn hide_popover(&mut self, cx: &mut Context<Self>) {
        if matches!(self.popover, PopoverMode::Hidden) {
            return;
        }
        self.preview_generation = self.preview_generation.wrapping_add(1);
        let _ = self.live_preview.drain_updates();
        self.stash_preview_thumbnails();
        let stale = std::mem::take(&mut self.stale_preview_images);
        self.reset_menu_navigation();
        self.overflow_scroll = 0;
        self.popover = PopoverMode::Hidden;
        self.popover_rect = None;
        self.manual_preview_lock = false;
        if let Some(pop_handle) = self.popover_handle {
            // Hide BEFORE clearing focusability so Haiku Desktop::HideWindow restores
            // keyboard focus to the user's previously active application (M-NEW-1).
            self.platform.set_window_visible(pop_handle, false);
            if self.popover_focusable && bridge::set_popover_focusable(false) {
                self.popover_focusable = false;
            }
            if !stale.is_empty() {
                // Release GPU atlas thumbnails immediately on popover hide instead of
                // retaining them until the next popover open.
                cx.defer(move |cx| {
                    let _ = cx.update_window(pop_handle, |_, window, _| {
                        for img in stale {
                            let _ = window.drop_image(img);
                        }
                    });
                });
            }
        }
        cx.notify();
    }

    /// Cancels hover previews and hides any open Deskbar popover before
    /// launching a companion RenkuOS shell overlay so popovers never occlude
    /// Mission Control, Spotlight, Control Center, or Notification Center.
    pub fn launch_shell_overlay(&mut self, app: ShellApp, cx: &mut Context<Self>) {
        let _ = self.hover_ctrl.dismiss();
        self.hide_popover(cx);
        if !bridge::launch_shell_app(app.binary_name(), app.signature()) {
            eprintln!(
                "[RenkuDeskbar] failed to launch shell overlay {}",
                app.binary_name()
            );
        }
    }

    /// Spawns `BRoster::Launch` off the UI thread while triggering the pinned
    /// Dock icon bounce immediately so visual feedback begins within 1 frame.
    fn spawn_async_app_launch(&mut self, path: &str, sig: &str, cx: &mut Context<Self>) {
        if path.is_empty() && sig.is_empty() {
            return;
        }
        let bounce_gen = if self.pinned_store.is_pinned(sig, path) {
            self.launch_bounces.trigger(sig, path)
        } else {
            0
        };
        let _ = self.hover_ctrl.dismiss();
        self.hide_popover(cx);
        if bounce_gen != 0 {
            cx.notify();
        }
        let path_owned = path.to_string();
        let sig_owned = sig.to_string();
        let rollback_key = if bounce_gen != 0 {
            Some((sig_owned.clone(), path_owned.clone()))
        } else {
            None
        };
        cx.spawn(async move |this, cx| {
            let launched = cx
                .background_executor()
                .spawn(async move {
                    if !path_owned.is_empty() && bridge::launch_path(&path_owned) {
                        return true;
                    }
                    if !sig_owned.is_empty() && bridge::launch_signature(&sig_owned) {
                        return true;
                    }
                    false
                })
                .await;
            if !launched
                && let Some((sig_rb, path_rb)) = rollback_key
            {
                let _ = this.update(cx, |st, cx| {
                    st.launch_bounces.clear_if_gen(&sig_rb, &path_rb, bounce_gen);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn launch_new_window(&mut self, path: &str, sig: &str, cx: &mut Context<Self>) {
        self.spawn_async_app_launch(path, sig, cx);
    }

    pub fn activate_or_launch_app(
        &mut self,
        path: &str,
        sig: &str,
        team_ids: &[i32],
        cx: &mut Context<Self>,
    ) {
        if !team_ids.is_empty() {
            let wins = bridge::list_team_windows(team_ids);
            if let Some(first) = wins.first() {
                bridge::focus_window(first.token, first.workspaces);
                let _ = self.hover_ctrl.dismiss();
                self.hide_popover(cx);
                return;
            }
        }
        self.spawn_async_app_launch(path, sig, cx);
    }

    /// Smart left-click behavior for Deskbar app icons:
    /// - 0 windows -> launch app
    /// - 1 window -> minimize if already active & visible, else focus
    /// - 2+ windows -> toggle locked live window preview picker
    pub fn handle_app_click(&mut self, anchor: PreviewAnchor, cx: &mut Context<Self>) {
        if anchor.team_ids.is_empty() {
            self.launch_new_window(&anchor.path, &anchor.signature, cx);
            return;
        }
        let wins = bridge::list_team_windows(&anchor.team_ids);
        match decide_app_click_action(&wins) {
            AppClickAction::LaunchNew => {
                self.launch_new_window(&anchor.path, &anchor.signature, cx);
            }
            AppClickAction::FocusWindow { token, workspaces } => {
                bridge::focus_window(token, workspaces);
                let _ = self.hover_ctrl.dismiss();
                self.hide_popover(cx);
            }
            AppClickAction::MinimizeWindow { token } => {
                bridge::minimize_window(token);
                let _ = self.hover_ctrl.dismiss();
                self.hide_popover(cx);
            }
            AppClickAction::ToggleWindowPicker => {
                let same_locked = self.manual_preview_lock
                    && self.is_same_preview_app(&anchor.signature, &anchor.path);
                if same_locked {
                    let _ = self.hover_ctrl.dismiss();
                    self.hide_popover(cx);
                } else {
                    self.manual_preview_lock = true;
                    self.hover_ctrl.force_open(anchor.clone());
                    self.open_preview_popover(anchor, cx);
                }
            }
        }
    }

    pub fn handle_dropped_paths(&mut self, cx: &mut Context<Self>) {
        let Some(bar_handle) = self.bar_handle else {
            return;
        };
        let paths = self.platform.poll_dropped_paths(bar_handle);
        if paths.is_empty() {
            return;
        }
        let drop_target = self
            .platform
            .query_mouse_screen(bar_handle)
            .and_then(|(mx, my, _)| {
                let lx = mx - self.bar_rect.x;
                let ly = my - self.bar_rect.y;
                self.drop_targets
                    .iter()
                    .find(|t| rect_contains(t.rect_local, lx, ly))
                    .cloned()
            });

        if let Some(target) = drop_target {
            let mut open_paths = Vec::new();
            for raw_path in paths.into_iter().take(MAX_DROPPED_PATHS_PER_BATCH) {
                let p = Path::new(&raw_path);
                if !p.is_absolute() {
                    continue;
                }
                let Ok(canon) = std::fs::canonicalize(p) else {
                    continue;
                };
                if !canon.is_file() && !canon.is_dir() {
                    continue;
                }
                if let Some(s) = canon.to_str()
                    && s.len() <= 1024
                    && !s.chars().any(is_unsafe_ui_char)
                {
                    open_paths.push(s.to_string());
                }
            }
            if !open_paths.is_empty() {
                let _ = bridge::launch_with_files(&target.path, &target.signature, &open_paths);
            }
            return;
        }

        let mut added = false;
        for raw_path in paths.into_iter().take(MAX_DROPPED_PATHS_PER_BATCH) {
            let p = Path::new(&raw_path);
            if !p.is_absolute() {
                continue;
            }
            let Ok(canon) = std::fs::canonicalize(p) else {
                continue;
            };
            if !canon.is_file() {
                continue;
            }
            let Some(canon_str) = canon.to_str() else {
                continue;
            };
            if let Some((sig, name)) = bridge::inspect_app_path(canon_str)
                && self.pinned_store.pin(PinnedApp {
                    signature: sig,
                    path: canon_str.to_string(),
                    display_name: name,
                })
            {
                added = true;
            }
        }
        if added {
            self.commit_pin_mutation(false, cx);
        }
    }

    pub fn tick(&mut self, cx: &mut Context<Self>) -> u64 {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick);
        self.last_tick = now;

        // 1. Drain Tracker drag-and-drop pinning paths and flush stale popover
        // thumbnails/icons even while the popover remains hidden (DB-M6).
        self.handle_dropped_paths(cx);
        if self.stale_preview_images.len() >= 16
            && let Some(pop_handle) = self.popover_handle
        {
            let stale = std::mem::take(&mut self.stale_preview_images);
            cx.defer(move |cx| {
                let _ = cx.update_window(pop_handle, |_, window, _| {
                    for img in stale {
                        let _ = window.drop_image(img);
                    }
                });
            });
        }
        if self.stale_bar_images.len() >= 16
            && let Some(bar_handle) = self.bar_handle
        {
            let stale = std::mem::take(&mut self.stale_bar_images);
            cx.defer(move |cx| {
                let _ = cx.update_window(bar_handle, |_, window, _| {
                    for img in stale {
                        let _ = window.drop_image(img);
                    }
                });
            });
        }

        // 2. Drain coalesced BDeskbar IPC commands
        while let Some(cmd) = bridge::poll_deskbar_ipc_command() {
            match cmd {
                DeskbarIpcCommand::SetLocation { position, expanded } => {
                    self.set_position(position, expanded, cx);
                }
                DeskbarIpcCommand::Expand(exp) => {
                    let pos = self.settings.position;
                    self.set_position(pos, exp, cx);
                }
                DeskbarIpcCommand::AlwaysOnTop(on_top) => {
                    self.set_always_on_top(on_top, cx);
                }
                DeskbarIpcCommand::AutoRaise(v) => {
                    self.set_auto_raise(v, cx);
                }
                DeskbarIpcCommand::AutoHide(v) => {
                    self.set_auto_hide(v, cx);
                }
                DeskbarIpcCommand::ReloadSettings => {
                    self.reload_settings_from_disk(cx);
                }
                DeskbarIpcCommand::ShowPreferences => {
                    self.hide_popover(cx);
                    let _ =
                        bridge::launch_path(renku_deskbar::autostart::RENKU_DESKBAR_PREFS_PATH);
                }
            }
        }

        // 3. Global pointer evaluation (popover/hover tracking + Auto-Hide / Auto-Raise)
        let pointer_active = self.is_popover_open() || self.hover_ctrl.is_busy();
        let edge_active =
            self.settings.auto_hide || (!self.settings.always_on_top && self.settings.auto_raise);
        let screen_mouse = if pointer_active || edge_active || self.pin_drag.is_some() {
            self.bar_handle
                .and_then(|h| self.platform.query_mouse_screen(h))
        } else {
            None
        };
        self.reconcile_pin_drag_with_mouse_buttons(screen_mouse, cx);

        if pointer_active {
            if let Some((mx, my, buttons)) = screen_mouse {
                let prev_buttons = self.last_mouse_buttons;
                self.last_mouse_buttons = buttons;
                let preview_anchor = if self.manual_preview_lock {
                    None
                } else {
                    self.active_preview_anchor_screen()
                };
                let action = evaluate_global_pointer(
                    mx,
                    my,
                    buttons,
                    prev_buttons,
                    self.bar_rect,
                    self.popover_rect,
                    preview_anchor,
                    self.settings.position,
                );
                match action {
                    PointerPopoverAction::DismissNow => {
                        let _ = self.hover_ctrl.dismiss();
                        self.hide_popover(cx);
                    }
                    PointerPopoverAction::StartCloseGrace => {
                        self.hover_ctrl.on_icon_leave();
                        self.hover_ctrl.on_popover_hover(false);
                    }
                    PointerPopoverAction::KeepOpen => {
                        let in_pop = self
                            .popover_rect
                            .is_some_and(|p| rect_contains(p, mx, my));
                        if in_pop {
                            self.hover_ctrl.on_popover_hover(true);
                        } else {
                            self.hover_ctrl.on_popover_hover(false);
                            self.hover_ctrl.on_icon_hover_alive();
                        }
                    }
                    PointerPopoverAction::None => {}
                }
            }
        } else {
            self.last_mouse_buttons = 0;
        }

        if edge_active {
            let force_revealed = self.is_popover_open()
                || self.hover_ctrl.is_busy()
                || self.pin_drag.is_some();
            let outcome = self.edge_ctrl.tick(
                dt,
                self.settings.auto_hide,
                self.settings.auto_raise,
                self.settings.always_on_top,
                force_revealed,
                screen_mouse.map(|(mx, my, _)| (mx, my)),
                self.base_bar_rect,
                self.screen.bounds,
                self.settings.position,
            );
            if outcome.frame_changed {
                let target = compute_auto_hide_frame(
                    self.base_bar_rect,
                    self.screen.bounds,
                    self.settings.position,
                    self.edge_ctrl.reveal_eased(),
                );
                let _ = self.apply_bar_window_rect(target);
            }
            if outcome.raise_bar {
                bridge::raise_deskbar_window();
            }
        }

        // 4. Advance Concept C roll-over preview debounce / close grace
        match self.hover_ctrl.tick(dt) {
            HoverTransition::Open(anchor) => {
                if self.settings.show_window_previews
                    && !matches!(
                        self.popover,
                        PopoverMode::RenkuMenu { .. }
                            | PopoverMode::AppContext(_)
                            | PopoverMode::ClockContext
                            | PopoverMode::OverflowApps { .. }
                    )
                {
                    self.open_preview_popover(anchor, cx);
                }
            }
            HoverTransition::Close => {
                if matches!(
                    self.popover,
                    PopoverMode::WindowPreview(_) | PopoverMode::AppTooltip { .. }
                ) {
                    self.hide_popover(cx);
                }
            }
            HoverTransition::NoChange => {}
        }

        // 5. Continuous live preview refresh (ONLY active while a preview popover is visible)
        let preview_dirty = self.tick_live_previews(now);

        // 6. Event-driven OS watcher updates + screen changes + native replicants + workspaces + clock
        bridge::check_slide_hide_watchdog();
        let ev = bridge::take_watcher_events();
        let mut bar_dirty = false;
        if (ev & bridge::EV_TRAY_CLICK) != 0
            && (self.is_popover_open() || self.hover_ctrl.is_busy())
        {
            let _ = self.hover_ctrl.dismiss();
            self.hide_popover(cx);
        }
        if (ev & bridge::EV_SCREEN_CHANGED) != 0 && self.refresh_screen_if_changed(cx) {
            bar_dirty = true;
        }
        if (ev & bridge::EV_REPLICANTS) != 0 && self.refresh_replicants() {
            bar_dirty = true;
        }
        if (ev & bridge::EV_APPS) != 0
            || now.duration_since(self.last_apps_refresh) >= Duration::from_secs(2)
        {
            self.last_apps_refresh = now;
            if self.refresh_teams() {
                bar_dirty = true;
            }
            if self.refresh_workspaces() {
                bar_dirty = true;
            }
        }
        if now.duration_since(self.last_clock_refresh) >= Duration::from_secs(1) {
            self.last_clock_refresh = now;
            if self.refresh_screen_if_changed(cx) {
                bar_dirty = true;
            }
            if self.refresh_workspaces() {
                bar_dirty = true;
            }
            if self.refresh_clock_only() {
                bar_dirty = true;
            }
        }
        if bar_dirty {
            cx.notify();
        } else if preview_dirty && let Some(pop_handle) = self.popover_handle {
            // Repaint ONLY the floating preview popover window so 20 FPS live
            // thumbnails never cause redundant full-width Deskbar bar redraws.
            cx.defer(move |cx| {
                let _ = cx.update_window(pop_handle, |_, window, _| window.refresh());
            });
        }

        idle_tick_interval_ms(
            self.edge_ctrl.is_animating(),
            matches!(self.popover, PopoverMode::WindowPreview(_)),
            self.is_popover_open() || self.hover_ctrl.is_busy(),
            edge_active,
            self.settings.show_seconds,
        )
    }
}
