// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Single GPUI-owned authoritative state model (`DeskbarModel`) shared by
//! Window 0 (Deskbar) and Window 1 (Floating Popover).

use crate::types::{
    BoundedIconCache, ContextMenuTarget, MenuSlideAnim, Palette, PinDragState, PopoverMode,
    PreparedMenuPane, PreparedMenuRow, PreviewContent, PreviewWindowCard, ShellApp,
    VISIBLE_MENU_FOLDER_ROWS, VISIBLE_MENU_ROOT_ROWS, bgra_to_render_image,
};
use gpui::{AnyWindowHandle, AppContext, Context, RenderImage};
use gpui_renku::RenkuPlatform;
use renku_deskbar::bridge::{self, DeskbarIpcCommand, ScreenInfo, TrayStatus};
use renku_deskbar::i18n::Catalog;
use renku_deskbar::live_preview::{
    LivePreviewWorker, live_preview_interval_ms, sampled_bgra_hash,
};
use renku_deskbar::menu::{
    MenuAppEntry, MenuFolderNav, MenuSection, MenuSlideDirection, load_system_applications,
    load_system_preferences,
};
use renku_deskbar::pinned::{
    PinnedApp, PinnedSlot, PinnedStore, RunningAppEntry, merge_pinned_and_running,
};
use renku_deskbar::position::{
    DeskbarPosition, DeskbarSettings, ScreenRect, compute_bar_rect_with_tray_height,
    compute_popover_rect,
};
use renku_deskbar::preview::{
    HoverPreviewController, HoverTransition, MAX_PREVIEW_CARDS, PointerPopoverAction,
    PreviewAnchor, compute_preview_popover_size, evaluate_global_pointer, rect_contains,
};
use renku_deskbar::replicants::{
    ReplicantTrayMetrics, clock_box_width, compute_tray_frame_horizontal,
    compute_tray_frame_vertical,
};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_DROPPED_PATHS_PER_BATCH: usize = 16;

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
    pub bar_rect: ScreenRect,
    pub popover_rect: Option<ScreenRect>,
    pub last_mouse_buttons: u32,
    pub tray: TrayStatus,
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
    pub menu_nav: MenuFolderNav,
    pub menu_slide: Option<MenuSlideAnim>,
    pub hover_ctrl: HoverPreviewController,
    pub manual_preview_lock: bool,
    pub popover: PopoverMode,
    pub pin_drag: Option<PinDragState>,
    pub last_tick: Instant,
    pub last_clock_refresh: Instant,
    pub last_apps_refresh: Instant,
}

impl DeskbarModel {
    pub fn palette(&self) -> Palette {
        let dark = self.force_dark.unwrap_or(self.tray.is_dark);
        Palette::for_mode(dark)
    }

    pub fn icon_for(&mut self, path: &str, signature: &str) -> Option<Arc<RenderImage>> {
        let key = if !signature.is_empty() {
            signature.to_ascii_lowercase()
        } else {
            path.to_string()
        };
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

    pub fn recompute_bar_frame(&mut self) -> bool {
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
            if let Some(bar_handle) = self.bar_handle {
                self.platform.set_window_frame(
                    bar_handle,
                    next_rect.x,
                    next_rect.y,
                    next_rect.w.round() as u32,
                    next_rect.h.round() as u32,
                );
            }
        }
        moved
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

    pub fn active_preview_anchor_screen(&self) -> Option<ScreenRect> {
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

    pub fn refresh_menus(&mut self) {
        self.menu_apps = load_system_applications();
        self.menu_prefs = load_system_preferences();
    }

    pub fn reset_menu_navigation(&mut self) {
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

    /// Prepares ONLY the visible slice (`<= 11` rows) of the currently navigated
    /// menu folder directly from `menu_apps`/`menu_prefs`, avoiding recursive
    /// cloning of nested folder trees at 60 FPS.
    pub fn prepare_active_menu_pane(&mut self, section: MenuSection) -> PreparedMenuPane {
        let folder_title = self.menu_nav.current_folder().map(str::to_string);
        let visible_rows = if folder_title.is_some() {
            VISIBLE_MENU_FOLDER_ROWS
        } else {
            VISIBLE_MENU_ROOT_ROWS
        };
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

    /// Persists pinned-app changes, refreshes running/pinned reconciliation,
    /// optionally dismisses any open popover, and notifies BOTH Deskbar and
    /// Popover views cleanly.
    pub fn commit_pin_mutation(&mut self, close_popover: bool, cx: &mut Context<Self>) {
        self.save_pins();
        self.refresh_teams();
        if close_popover {
            let _ = self.hover_ctrl.dismiss();
            self.hide_popover(cx);
        }
        cx.notify();
    }

    pub fn set_position(&mut self, pos: DeskbarPosition, expanded: bool, cx: &mut Context<Self>) {
        self.pin_drag = None;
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
        if let Some(bar_handle) = self.bar_handle {
            self.platform.set_window_frame(
                bar_handle,
                rect.x,
                rect.y,
                rect.w.round() as u32,
                rect.h.round() as u32,
            );
        }
        self.last_tray_config = None;
        self.sync_replicant_tray();
        cx.notify();
    }

    pub fn set_always_on_top(&mut self, on_top: bool, cx: &mut Context<Self>) {
        self.settings.always_on_top = on_top;
        self.save_settings();
        bridge::update_deskbar_ipc_state(self.settings.position, self.settings.expanded, on_top);
        if let Some(bar_handle) = self.bar_handle {
            self.platform.set_window_always_on_top(bar_handle, on_top);
        }
        cx.notify();
    }

    /// Reloads `settings.json` and `pinned.json` from disk after an external
    /// edit (such as `RenkuDeskbar Preferences`) and applies position, layout,
    /// clock, window-level, preview, and pinned-app changes live.
    pub fn reload_settings_from_disk(&mut self, cx: &mut Context<Self>) {
        let next_settings = DeskbarSettings::load(&self.settings_path);
        let next_pins = PinnedStore::load_or_default(&self.pinned_path);

        let geom_changed = next_settings.position != self.settings.position
            || next_settings.expanded != self.settings.expanded
            || next_settings.show_date != self.settings.show_date
            || next_settings.show_seconds != self.settings.show_seconds;
        let aot_changed = next_settings.always_on_top != self.settings.always_on_top;

        self.settings = next_settings;
        self.pinned_store = next_pins;
        self.pin_drag = None;

        if !self.settings.show_window_previews
            && matches!(self.popover, PopoverMode::WindowPreview(_))
        {
            let _ = self.hover_ctrl.dismiss();
            self.hide_popover(cx);
        }
        if geom_changed {
            self.hide_popover(cx);
        }

        self.refresh_teams();
        bridge::update_deskbar_ipc_state(
            self.settings.position,
            self.settings.expanded,
            self.settings.always_on_top,
        );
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
        self.popover_rect = Some(pop_rect);
        self.platform.set_window_frame(
            pop_handle,
            pop_rect.x,
            pop_rect.y,
            pop_rect.w.round() as u32,
            pop_rect.h.round() as u32,
        );
        self.platform.set_window_visible(pop_handle, true);
        cx.notify();
    }

    pub fn open_preview_popover(&mut self, anchor: PreviewAnchor, cx: &mut Context<Self>) {
        if self.popover_handle.is_none() {
            return;
        }
        self.preview_generation = self.preview_generation.wrapping_add(1);
        let _ = self.live_preview.drain_updates();
        bridge::keep_window_previews(true);
        let wins = bridge::list_team_windows(&anchor.team_ids);
        let mut cards = Vec::with_capacity(wins.len().min(MAX_PREVIEW_CARDS));
        for w in wins.into_iter().take(MAX_PREVIEW_CARDS) {
            let (thumb, content_hash) = match self.preview_session.capture_borrowed(w.token) {
                Some((width, height, slice)) => {
                    let hash = sampled_bgra_hash(width, height, slice);
                    let img = bgra_to_render_image(width, height, slice.to_vec());
                    (img, hash)
                }
                None => (None, 0),
            };
            cards.push(PreviewWindowCard {
                info: w,
                thumbnail: thumb,
                content_hash,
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
        self.last_preview_refresh = Instant::now();
        self.show_popover_at(pop_rect, cx);
    }

    /// Drains changed frames from [`LivePreviewWorker`] into the open preview
    /// popover (evicting replaced GPU atlas textures cleanly) and submits the
    /// next non-blocking capture batch on an adaptive cadence.
    fn tick_live_previews(&mut self, now: Instant) -> bool {
        let updates = self.live_preview.drain_updates();
        let PopoverMode::WindowPreview(content) = &mut self.popover else {
            return false;
        };
        if content.windows.is_empty() {
            return false;
        }

        let expected_gen = self.preview_generation;
        let mut dirty = false;
        for upd in updates {
            if upd.generation != expected_gen {
                continue;
            }
            if let Some(card) = content.windows.iter_mut().find(|c| c.info.token == upd.token)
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

        let interval = Duration::from_millis(live_preview_interval_ms(content.windows.len()));
        if now.duration_since(self.last_preview_refresh) >= interval {
            let batch: Vec<(i32, u64)> = content
                .windows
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
                let (pw, ph) =
                    compute_preview_popover_size(content.windows.len(), self.screen.bounds.w);
                remaining_rect = Some(compute_popover_rect(
                    self.screen.bounds,
                    self.bar_rect,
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
        self.show_popover_at(pop_rect, cx);
    }

    pub fn open_context_menu(&mut self, target: ContextMenuTarget, cx: &mut Context<Self>) {
        self.pin_drag = None;
        if self.popover_handle.is_none() {
            return;
        }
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
        self.popover = PopoverMode::Hidden;
        self.popover_rect = None;
        self.manual_preview_lock = false;
        if let Some(pop_handle) = self.popover_handle {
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
            self.platform.set_window_visible(pop_handle, false);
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

    pub fn activate_or_launch_app(
        &mut self,
        path: &str,
        sig: &str,
        team_ids: &[i32],
        cx: &mut Context<Self>,
    ) {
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

    pub fn handle_dropped_paths(&mut self, cx: &mut Context<Self>) {
        let Some(bar_handle) = self.bar_handle else {
            return;
        };
        let paths = self.platform.poll_dropped_paths(bar_handle);
        if paths.is_empty() {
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
                    self.settings.auto_raise = v;
                    self.save_settings();
                }
                DeskbarIpcCommand::AutoHide(v) => {
                    self.settings.auto_hide = v;
                    self.save_settings();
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

        // 3. Global pointer evaluation (ONLY while popover open or hover pending)
        let pointer_active = self.is_popover_open() || self.hover_ctrl.is_busy();
        if pointer_active {
            if let Some(bar_handle) = self.bar_handle
                && let Some((mx, my, buttons)) = self.platform.query_mouse_screen(bar_handle)
            {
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

        // 4. Advance Concept C roll-over preview debounce / close grace
        match self.hover_ctrl.tick(dt) {
            HoverTransition::Open(anchor) => {
                if self.settings.show_window_previews
                    && !matches!(
                        self.popover,
                        PopoverMode::RenkuMenu { .. } | PopoverMode::AppContext(_)
                    )
                {
                    self.open_preview_popover(anchor, cx);
                }
            }
            HoverTransition::Close => {
                if matches!(self.popover, PopoverMode::WindowPreview(_)) {
                    self.hide_popover(cx);
                }
            }
            HoverTransition::NoChange => {}
        }

        // 5. Continuous live preview refresh (ONLY active while a preview popover is visible)
        let preview_dirty = self.tick_live_previews(now);

        // 6. Event-driven OS watcher updates + screen changes + native replicants + zero-IPC clock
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
        }
        if now.duration_since(self.last_clock_refresh) >= Duration::from_secs(1) {
            self.last_clock_refresh = now;
            if self.refresh_screen_if_changed(cx) {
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

        if matches!(self.popover, PopoverMode::WindowPreview(_)) {
            33u64
        } else if self.is_popover_open() || self.hover_ctrl.is_busy() {
            40u64
        } else {
            250u64
        }
    }
}
