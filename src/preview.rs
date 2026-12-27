// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Concept C Roll-Over Window Preview state machine and popover sizing.
//!
//! Manages hover open debounce (instant when sliding between adjacent running
//! icons while a preview is already open) and close grace period so moving the
//! pointer across the 8px gap from the Deskbar into the Preview Popover never
//! flickers or prematurely dismisses.

#![forbid(unsafe_code)]

use crate::position::{DeskbarPosition, ScreenRect};
use std::time::Duration;

/// Delay before opening the first roll-over preview (prevents flicker when
/// sweeping rapidly across the Deskbar).
pub const HOVER_OPEN_DELAY: Duration = Duration::from_millis(120);
/// Grace period after leaving both the Deskbar icon and the Popover while
/// crossing the 8px bridge corridor into the preview card.
pub const HOVER_CLOSE_GRACE: Duration = Duration::from_millis(160);

pub const PREVIEW_CARD_W: f32 = 216.0;
pub const PREVIEW_CARD_H: f32 = 152.0;
pub const PREVIEW_CARD_GAP: f32 = 10.0;
pub const PREVIEW_PADDING: f32 = 12.0;
pub const PREVIEW_FOOTER_H: f32 = 36.0;
pub const MAX_PREVIEW_CARDS: usize = 4;
pub const PREVIEW_CAPTURE_W: u32 = 260;
pub const PREVIEW_CAPTURE_H: u32 = 164;

#[derive(Debug, Clone, PartialEq)]
pub struct PreviewAnchor {
    pub signature: String,
    pub path: String,
    pub app_name: String,
    pub is_pinned: bool,
    pub team_ids: Vec<i32>,
    pub anchor_local: ScreenRect,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HoverTransition {
    NoChange,
    Open(PreviewAnchor),
    Close,
}

#[derive(Debug, Clone, Default)]
pub struct HoverPreviewController {
    active: Option<PreviewAnchor>,
    pending: Option<(PreviewAnchor, Duration)>,
    bar_hover_active: bool,
    popover_hovered: bool,
    leave_elapsed: Option<Duration>,
}

impl HoverPreviewController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn active(&self) -> Option<&PreviewAnchor> {
        self.active.as_ref()
    }

    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    /// Returns `true` while a hover open debounce, close grace, or open preview
    /// requires fast pointer/timer polling.
    pub fn is_busy(&self) -> bool {
        self.active.is_some() || self.pending.is_some() || self.leave_elapsed.is_some()
    }

    pub fn pending_anchor(&self) -> Option<&PreviewAnchor> {
        self.pending.as_ref().map(|(a, _)| a)
    }

    /// Called when the pointer enters a running app icon on the Deskbar.
    pub fn on_icon_enter(&mut self, anchor: PreviewAnchor) -> HoverTransition {
        self.bar_hover_active = true;
        self.leave_elapsed = None;

        // Already showing this exact app -> keep open cleanly.
        if let Some(cur) = &self.active {
            if cur.signature.eq_ignore_ascii_case(&anchor.signature) && cur.path == anchor.path {
                self.pending = None;
                return HoverTransition::NoChange;
            }
            // Sliding directly from one open preview to another running icon ->
            // switch immediately with zero debounce delay (snappy Concept C feel).
            self.active = Some(anchor.clone());
            self.pending = None;
            return HoverTransition::Open(anchor);
        }

        self.pending = Some((anchor, Duration::ZERO));
        HoverTransition::NoChange
    }

    /// Called when the pointer leaves the entire Deskbar or an unspecified icon.
    pub fn on_icon_leave(&mut self) {
        self.bar_hover_active = false;
        self.pending = None;
        if self.active.is_some() && !self.popover_hovered && self.leave_elapsed.is_none() {
            self.leave_elapsed = Some(Duration::ZERO);
        }
    }

    /// Called when a specific icon fires `.on_hover(false)`. Ignores stale
    /// leave events from a previously hovered icon when GPUI dispatches
    /// reverse-paint-order hover callbacks after a newer icon already entered.
    pub fn on_icon_leave_for(&mut self, signature: &str, path: &str) {
        let matches_anchor = |a: &PreviewAnchor| {
            a.signature.eq_ignore_ascii_case(signature) && a.path == path
        };
        if let Some((pend, _)) = &self.pending
            && matches_anchor(pend)
        {
            self.pending = None;
        }
        if let Some(cur) = &self.active {
            if !matches_anchor(cur) {
                return;
            }
            self.bar_hover_active = false;
            if !self.popover_hovered && self.leave_elapsed.is_none() {
                self.leave_elapsed = Some(Duration::ZERO);
            }
        } else if self.pending.is_none() {
            self.bar_hover_active = false;
        }
    }

    /// Re-affirms that the global pointer is still over the active anchor icon,
    /// cancelling any pending close grace timer.
    pub fn on_icon_hover_alive(&mut self) {
        self.bar_hover_active = true;
        self.leave_elapsed = None;
    }

    /// Called when the pointer enters or leaves the floating Preview Popover.
    pub fn on_popover_hover(&mut self, inside: bool) {
        self.popover_hovered = inside;
        if inside {
            self.leave_elapsed = None;
        } else if self.active.is_some() && !self.bar_hover_active && self.leave_elapsed.is_none() {
            self.leave_elapsed = Some(Duration::ZERO);
        }
    }

    /// Forces the preview open immediately (used by CLI `--open-preview` or keyboard).
    pub fn force_open(&mut self, anchor: PreviewAnchor) -> HoverTransition {
        self.bar_hover_active = true;
        self.leave_elapsed = None;
        self.pending = None;
        self.active = Some(anchor.clone());
        HoverTransition::Open(anchor)
    }

    /// Immediately dismisses any open or pending preview (e.g. click, Esc, menu open).
    pub fn dismiss(&mut self) -> HoverTransition {
        let was_open = self.active.take().is_some();
        self.pending = None;
        self.bar_hover_active = false;
        self.popover_hovered = false;
        self.leave_elapsed = None;
        if was_open {
            HoverTransition::Close
        } else {
            HoverTransition::NoChange
        }
    }

    /// Advances timers by `dt` and returns any state transition.
    pub fn tick(&mut self, dt: Duration) -> HoverTransition {
        if let Some((anchor, elapsed)) = self.pending.as_mut() {
            *elapsed = elapsed.saturating_add(dt);
            if *elapsed >= HOVER_OPEN_DELAY {
                let ready = anchor.clone();
                self.pending = None;
                self.active = Some(ready.clone());
                return HoverTransition::Open(ready);
            }
        }
        if let Some(elapsed) = self.leave_elapsed.as_mut() {
            if self.bar_hover_active || self.popover_hovered {
                self.leave_elapsed = None;
                return HoverTransition::NoChange;
            }
            *elapsed = elapsed.saturating_add(dt);
            if *elapsed >= HOVER_CLOSE_GRACE {
                self.leave_elapsed = None;
                self.active = None;
                return HoverTransition::Close;
            }
        }
        HoverTransition::NoChange
    }
}

/// Computes the exact pixel `(width, height)` of the Concept C Roll-Over Window
/// Preview Popover for `window_count` windows (clamped to `1..=MAX_PREVIEW_CARDS`
/// cards across, or a compact single-row action strip when `window_count == 0`).
pub fn compute_preview_popover_size(window_count: usize, max_screen_w: f32) -> (f32, f32) {
    if window_count == 0 {
        return (248.0, 92.0);
    }
    let cols = window_count.clamp(1, MAX_PREVIEW_CARDS) as f32;
    let raw_w = PREVIEW_PADDING * 2.0 + cols * PREVIEW_CARD_W + (cols - 1.0) * PREVIEW_CARD_GAP;
    let w = raw_w.min((max_screen_w - 32.0).max(240.0));
    let h = PREVIEW_PADDING * 2.0 + PREVIEW_CARD_H + 8.0 + PREVIEW_FOOTER_H;
    (w, h)
}

/// Truncates a window or application title cleanly on UTF-8 character
/// boundaries, appending `'…'` when it exceeds `max_chars`.
pub fn truncate_title(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars - 1).collect();
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

/// Outcome of evaluating the live global screen pointer against the Deskbar
/// and any currently open floating popover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerPopoverAction {
    None,
    KeepOpen,
    StartCloseGrace,
    DismissNow,
}

#[inline]
pub fn rect_contains(r: ScreenRect, x: f32, y: f32) -> bool {
    x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h
}

/// Ensures an estimated local anchor rect contains the live pointer location
/// inside the hovered element (correcting variable-width running app pills or
/// dynamically sized vertical rails so both popover placement and roll-out
/// tracking align with the real painted button).
pub fn reconcile_anchor_with_pointer(
    estimated: ScreenRect,
    pointer_local_x: f32,
    pointer_local_y: f32,
) -> ScreenRect {
    if pointer_local_x < 0.0 || pointer_local_y < 0.0 {
        return estimated;
    }
    let x = if pointer_local_x >= estimated.x && pointer_local_x <= estimated.x + estimated.w {
        estimated.x
    } else {
        (pointer_local_x - estimated.w * 0.5).max(0.0)
    };
    let y = if pointer_local_y >= estimated.y && pointer_local_y <= estimated.y + estimated.h {
        estimated.y
    } else {
        (pointer_local_y - estimated.h * 0.5).max(0.0)
    };
    ScreenRect::new(x, y, estimated.w, estimated.h)
}

/// Computes the narrow bridge corridor spanning strictly the gap between an
/// anchor app icon on the Deskbar and its floating Window Preview popover so
/// gliding straight from the icon into the preview card never flickers, while
/// rolling away in any other direction leaves the corridor immediately.
pub fn build_hover_corridor(
    anchor_screen: ScreenRect,
    popover_rect: ScreenRect,
    bar_pos: DeskbarPosition,
) -> ScreenRect {
    const SLOP: f32 = 8.0;
    if bar_pos.is_horizontal() {
        let x0 = (anchor_screen.x - SLOP).min(popover_rect.x);
        let x1 = (anchor_screen.x + anchor_screen.w + SLOP).max(popover_rect.x + popover_rect.w);
        let (y0, y1) = if popover_rect.y + popover_rect.h <= anchor_screen.y {
            (popover_rect.y + popover_rect.h, anchor_screen.y)
        } else {
            (anchor_screen.y + anchor_screen.h, popover_rect.y)
        };
        ScreenRect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
    } else {
        let y0 = (anchor_screen.y - SLOP).min(popover_rect.y);
        let y1 = (anchor_screen.y + anchor_screen.h + SLOP).max(popover_rect.y + popover_rect.h);
        let (x0, x1) = if popover_rect.x + popover_rect.w <= anchor_screen.x {
            (popover_rect.x + popover_rect.w, anchor_screen.x)
        } else {
            (anchor_screen.x + anchor_screen.w, popover_rect.x)
        };
        ScreenRect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
    }
}

/// Evaluates the live global pointer position & button edge against the
/// Deskbar and any open popover:
/// - Any fresh click (`buttons != 0 && prev_buttons == 0`) outside BOTH the
///   Deskbar and the open popover returns `DismissNow` (clicking desktop or
///   another window dismisses Menu, ContextMenu, and WindowPreview instantly).
/// - When a Window Preview is active (`preview_anchor_screen.is_some()`),
///   keeps it open over the anchor icon or popover, uses close grace only in
///   the narrow bridge corridor between them, and returns `DismissNow` as soon
///   as the pointer rolls outside.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_global_pointer(
    x: f32,
    y: f32,
    buttons: u32,
    prev_buttons: u32,
    bar_rect: ScreenRect,
    popover_rect: Option<ScreenRect>,
    preview_anchor_screen: Option<ScreenRect>,
    bar_pos: DeskbarPosition,
) -> PointerPopoverAction {
    let in_bar = rect_contains(bar_rect, x, y);
    let in_pop = popover_rect.is_some_and(|p| rect_contains(p, x, y));

    if popover_rect.is_some() && buttons != 0 && prev_buttons == 0 && !in_bar && !in_pop {
        return PointerPopoverAction::DismissNow;
    }

    if let Some(anchor) = preview_anchor_screen {
        let padded_anchor = ScreenRect::new(
            anchor.x - 4.0,
            anchor.y - 4.0,
            anchor.w + 8.0,
            anchor.h + 8.0,
        );
        if in_pop || rect_contains(padded_anchor, x, y) {
            return PointerPopoverAction::KeepOpen;
        }
        if let Some(pop) = popover_rect {
            let corridor = build_hover_corridor(padded_anchor, pop, bar_pos);
            if rect_contains(corridor, x, y) {
                return PointerPopoverAction::StartCloseGrace;
            }
        }
        // Moving along the Deskbar itself uses the short 160ms grace so sliding
        // directly to an adjacent running app icon swaps smoothly without flash,
        // while rolling onto empty desktop dismisses immediately.
        if in_bar {
            return PointerPopoverAction::StartCloseGrace;
        }
        return PointerPopoverAction::DismissNow;
    }

    PointerPopoverAction::None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anchor(sig: &str, x: f32) -> PreviewAnchor {
        PreviewAnchor {
            signature: sig.into(),
            path: format!("/boot/system/apps/{sig}"),
            app_name: sig.into(),
            is_pinned: true,
            team_ids: vec![42],
            anchor_local: ScreenRect::new(x, 4.0, 36.0, 36.0),
        }
    }

    #[test]
    fn debounces_initial_hover_then_switches_instantly_between_adjacent_icons() {
        let mut ctrl = HoverPreviewController::new();
        assert_eq!(ctrl.on_icon_enter(anchor("Terminal", 200.0)), HoverTransition::NoChange);
        assert_eq!(ctrl.tick(Duration::from_millis(80)), HoverTransition::NoChange);
        assert!(matches!(
            ctrl.tick(Duration::from_millis(80)),
            HoverTransition::Open(ref a) if a.app_name == "Terminal"
        ));

        // Sliding to adjacent running app swaps immediately without debounce
        assert!(matches!(
            ctrl.on_icon_enter(anchor("Tracker", 244.0)),
            HoverTransition::Open(ref a) if a.app_name == "Tracker"
        ));
    }

    #[test]
    fn grace_period_keeps_popover_open_while_crossing_gap_and_closes_after_exit() {
        let mut ctrl = HoverPreviewController::new();
        ctrl.force_open(anchor("Terminal", 200.0));

        // Leave icon to cross the 8px gap -> stays open during grace window
        ctrl.on_icon_leave();
        assert_eq!(ctrl.tick(Duration::from_millis(100)), HoverTransition::NoChange);
        assert!(ctrl.is_open());

        // Enter popover -> cancels close timer
        ctrl.on_popover_hover(true);
        assert_eq!(ctrl.tick(Duration::from_millis(500)), HoverTransition::NoChange);
        assert!(ctrl.is_open());

        // Leave popover -> closes cleanly after grace period
        ctrl.on_popover_hover(false);
        assert_eq!(ctrl.tick(Duration::from_millis(80)), HoverTransition::NoChange);
        assert_eq!(ctrl.tick(Duration::from_millis(100)), HoverTransition::Close);
        assert!(!ctrl.is_open());
    }

    #[test]
    fn preview_popover_size_scales_for_multiple_windows_and_clamps_to_screen() {
        let (w1, h1) = compute_preview_popover_size(1, 1920.0);
        let (w2, h2) = compute_preview_popover_size(2, 1920.0);
        let (w4, _) = compute_preview_popover_size(4, 1920.0);
        let (w6, _) = compute_preview_popover_size(6, 1920.0);
        assert!(w2 > w1 && w4 > w2);
        assert_eq!(w4, w6, "cards clamp cleanly at MAX_PREVIEW_CARDS");
        assert_eq!(h1, h2);

        let (w_narrow, _) = compute_preview_popover_size(4, 640.0);
        assert!(w_narrow <= 608.0);
    }

    #[test]
    fn truncates_long_window_titles_with_ellipsis_utf8_safely() {
        assert_eq!(truncate_title("Terminal", 24), "Terminal");
        let t = truncate_title("Welcome to Haiku! - WebPositive", 24);
        assert!(t.ends_with('…'));
        assert!(t.chars().count() <= 24);
        let fr = truncate_title("Préférences système — Apparence & Thème", 22);
        assert!(fr.ends_with('…'));
        assert!(fr.chars().count() <= 22);
    }

    #[test]
    fn outside_click_immediately_dismisses_any_open_popover_while_inside_click_keeps_open() {
        let bar = ScreenRect::new(0.0, 1236.0, 2048.0, 44.0);
        let menu = ScreenRect::new(8.0, 798.0, 324.0, 430.0);

        // Fresh left click on empty desktop -> DismissNow
        assert_eq!(
            evaluate_global_pointer(
                900.0,
                500.0,
                1,
                0,
                bar,
                Some(menu),
                None,
                DeskbarPosition::Bottom,
            ),
            PointerPopoverAction::DismissNow
        );
        // Click inside the menu popover -> None (handled by popover UI)
        assert_eq!(
            evaluate_global_pointer(
                100.0,
                900.0,
                1,
                0,
                bar,
                Some(menu),
                None,
                DeskbarPosition::Bottom,
            ),
            PointerPopoverAction::None
        );
        // Click inside Deskbar -> None (handled by Deskbar buttons)
        assert_eq!(
            evaluate_global_pointer(
                50.0,
                1255.0,
                1,
                0,
                bar,
                Some(menu),
                None,
                DeskbarPosition::Bottom,
            ),
            PointerPopoverAction::None
        );
    }

    #[test]
    fn preview_rollout_keeps_icon_popover_and_corridor_but_dismisses_outside() {
        let bar = ScreenRect::new(0.0, 1236.0, 2048.0, 44.0);
        let anchor_screen = ScreenRect::new(199.0, 1239.0, 38.0, 38.0);
        let pop = ScreenRect::new(98.0, 1008.0, 240.0, 220.0); // 8px above bar (y=1228..1236)

        // On icon -> KeepOpen
        assert_eq!(
            evaluate_global_pointer(
                218.0,
                1255.0,
                0,
                0,
                bar,
                Some(pop),
                Some(anchor_screen),
                DeskbarPosition::Bottom,
            ),
            PointerPopoverAction::KeepOpen
        );
        // Inside preview popover -> KeepOpen
        assert_eq!(
            evaluate_global_pointer(
                218.0,
                1100.0,
                0,
                0,
                bar,
                Some(pop),
                Some(anchor_screen),
                DeskbarPosition::Bottom,
            ),
            PointerPopoverAction::KeepOpen
        );
        // Crossing the 8px vertical corridor between icon & popover -> StartCloseGrace
        assert_eq!(
            evaluate_global_pointer(
                218.0,
                1232.0,
                0,
                0,
                bar,
                Some(pop),
                Some(anchor_screen),
                DeskbarPosition::Bottom,
            ),
            PointerPopoverAction::StartCloseGrace
        );
        // Rolled off icon to empty desktop -> DismissNow
        assert_eq!(
            evaluate_global_pointer(
                500.0,
                900.0,
                0,
                0,
                bar,
                Some(pop),
                Some(anchor_screen),
                DeskbarPosition::Bottom,
            ),
            PointerPopoverAction::DismissNow
        );
        // Rolled off icon to unrelated part of bar -> StartCloseGrace (allows smooth
        // glide across icons, closes in 160ms if staying on empty bar)
        assert_eq!(
            evaluate_global_pointer(
                600.0,
                1255.0,
                0,
                0,
                bar,
                Some(pop),
                Some(anchor_screen),
                DeskbarPosition::Bottom,
            ),
            PointerPopoverAction::StartCloseGrace
        );

        // Variable-width pill anchor reconciles to the real pointer location
        let est = ScreenRect::new(450.0, 5.0, 134.0, 34.0);
        let rec = reconcile_anchor_with_pointer(est, 360.0, 20.0);
        assert!(rect_contains(rec, 360.0, 20.0));
        assert_eq!(rec.y, 5.0);
    }

    #[test]
    fn reverse_order_hover_leave_from_previous_icon_does_not_close_new_active_icon() {
        // Reproduces GPUI reverse-paint-order hover dispatch when moving from
        // idx 0 (Tracker) to idx 2 (StyledEdit): StyledEdit's on_hover(true)
        // fires FIRST, then Tracker's stale on_hover(false) fires SECOND.
        let mut ctrl = HoverPreviewController::new();
        ctrl.force_open(anchor("Tracker", 199.0));

        assert!(matches!(
            ctrl.on_icon_enter(anchor("StyledEdit", 283.0)),
            HoverTransition::Open(ref a) if a.app_name == "StyledEdit"
        ));
        // Stale leave for Tracker must NOT cancel StyledEdit!
        ctrl.on_icon_leave_for("Tracker", "/boot/system/apps/Tracker");
        assert_eq!(ctrl.tick(Duration::from_millis(400)), HoverTransition::NoChange);
        assert!(ctrl.is_open());
        assert_eq!(ctrl.active().unwrap().app_name, "StyledEdit");

        // Actual leave for StyledEdit DOES close after grace period.
        ctrl.on_icon_leave_for("StyledEdit", "/boot/system/apps/StyledEdit");
        assert_eq!(ctrl.tick(Duration::from_millis(200)), HoverTransition::Close);
        assert!(!ctrl.is_open());
    }
}
