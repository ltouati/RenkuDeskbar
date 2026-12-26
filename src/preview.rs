// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Concept C Roll-Over Window Preview state machine and popover sizing.
//!
//! Manages hover open debounce (instant when sliding between adjacent running
//! icons while a preview is already open) and close grace period so moving the
//! pointer across the 8px gap from the Deskbar into the Preview Popover never
//! flickers or prematurely dismisses.

#![forbid(unsafe_code)]

use crate::position::ScreenRect;
use std::time::Duration;

/// Delay before opening the first roll-over preview (prevents flicker when
/// sweeping rapidly across the Deskbar).
pub const HOVER_OPEN_DELAY: Duration = Duration::from_millis(140);
/// Grace period after leaving both the Deskbar icon and the Popover before
/// hiding, allowing the user to glide across the 8px gap into the preview card.
pub const HOVER_CLOSE_GRACE: Duration = Duration::from_millis(240);

pub const PREVIEW_CARD_W: f32 = 216.0;
pub const PREVIEW_CARD_H: f32 = 152.0;
pub const PREVIEW_CARD_GAP: f32 = 10.0;
pub const PREVIEW_PADDING: f32 = 12.0;
pub const PREVIEW_FOOTER_H: f32 = 36.0;
pub const MAX_PREVIEW_CARDS: usize = 4;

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

    /// Called when the pointer leaves the Deskbar icon or leaves the bar itself.
    pub fn on_icon_leave(&mut self) {
        self.bar_hover_active = false;
        self.pending = None;
        if self.active.is_some() && !self.popover_hovered && self.leave_elapsed.is_none() {
            self.leave_elapsed = Some(Duration::ZERO);
        }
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
        assert_eq!(ctrl.tick(Duration::from_millis(120)), HoverTransition::NoChange);
        assert_eq!(ctrl.tick(Duration::from_millis(150)), HoverTransition::Close);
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
}
