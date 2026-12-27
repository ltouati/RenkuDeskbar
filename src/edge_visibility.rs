// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Pure, deterministic state machine for RenkuDeskbar screen-edge Auto-Hide
//! (smooth slide off-edge to a 3px trigger strip across all 6 Deskbar positions)
//! and Auto-Raise (edge-triggered window raise when `always_on_top` is off).

#![forbid(unsafe_code)]

use crate::position::{DeskbarPosition, ScreenRect};
use crate::preview::rect_contains;
use std::time::Duration;

/// Grace delay after pointer leaves the bar before auto-hide begins sliding out.
pub const AUTO_HIDE_DELAY: Duration = Duration::from_millis(450);
/// Duration of the slide-out (hide) animation.
pub const AUTO_HIDE_OUT_DURATION: Duration = Duration::from_millis(180);
/// Duration of the slide-in (reveal) animation.
pub const AUTO_HIDE_IN_DURATION: Duration = Duration::from_millis(140);
/// Visible sliver remaining along the screen edge when auto-hidden.
pub const AUTO_HIDE_STRIP_PX: f32 = 3.0;
/// Edge hit-zone thickness in logical pixels for triggering reveal or auto-raise.
pub const EDGE_TRIGGER_PX: f32 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EdgeTickOutcome {
    /// Bar slide progress changed; caller should reposition the native bar frame.
    pub frame_changed: bool,
    /// Auto-raise triggered on edge entry; caller should raise the bar window.
    pub raise_bar: bool,
}

#[derive(Debug, Clone)]
pub struct EdgeVisibilityController {
    /// Linear progress `0.0` (hidden to 3px edge strip) ..= `1.0` (fully visible).
    progress: f32,
    /// Target visibility (`true` = revealed, `false` = hidden).
    want_visible: bool,
    /// Time pointer has remained outside while revealed and auto-hide is enabled.
    outside_elapsed: Duration,
    /// Tracks whether pointer was already inside the edge trigger zone so
    /// auto-raise fires once per edge entry instead of spamming every tick.
    in_raise_edge: bool,
}

impl Default for EdgeVisibilityController {
    fn default() -> Self {
        Self::new()
    }
}

impl EdgeVisibilityController {
    pub fn new() -> Self {
        Self {
            progress: 1.0,
            want_visible: true,
            outside_elapsed: Duration::ZERO,
            in_raise_edge: false,
        }
    }

    /// Eased reveal factor in `0.0..=1.0` (`0.0` = hidden, `1.0` = revealed).
    pub fn reveal_eased(&self) -> f32 {
        let p = self.progress.clamp(0.0, 1.0);
        if p <= 0.0 {
            0.0
        } else if p >= 1.0 {
            1.0
        } else {
            let inv = 1.0 - p;
            1.0 - inv * inv * inv
        }
    }

    pub fn is_hidden(&self) -> bool {
        self.progress <= 0.001 && !self.want_visible
    }

    pub fn is_animating(&self) -> bool {
        (self.want_visible && self.progress < 1.0) || (!self.want_visible && self.progress > 0.0)
    }

    /// Forces Deskbar immediately visible (e.g. when auto-hide is disabled or
    /// settings/position change). Returns `true` if progress changed.
    pub fn reset_revealed(&mut self) -> bool {
        let changed = (self.progress - 1.0).abs() > 1e-4;
        self.progress = 1.0;
        self.want_visible = true;
        self.outside_elapsed = Duration::ZERO;
        self.in_raise_edge = false;
        changed
    }

    /// Advances the auto-hide / auto-raise controller by `dt`. Evaluates
    /// `auto_raise` edge-entry independently of `auto_hide` so combining both
    /// raises Deskbar cleanly above maximized windows while sliding in (`H-6`).
    #[allow(clippy::too_many_arguments)]
    pub fn tick(
        &mut self,
        dt: Duration,
        auto_hide: bool,
        auto_raise: bool,
        always_on_top: bool,
        force_revealed: bool,
        pointer: Option<(f32, f32)>,
        base_bar_rect: ScreenRect,
        screen: ScreenRect,
        pos: DeskbarPosition,
    ) -> EdgeTickOutcome {
        let trigger_rect = edge_trigger_rect(base_bar_rect, screen, pos);
        let in_trigger = pointer.is_some_and(|(mx, my)| rect_contains(trigger_rect, mx, my));
        let in_bar = pointer.is_some_and(|(mx, my)| rect_contains(base_bar_rect, mx, my));

        let mut raise_bar = false;
        if !always_on_top && auto_raise {
            let was_in = self.in_raise_edge;
            let bar_visible_for_hover = !auto_hide || self.progress > 0.05;
            self.in_raise_edge = in_trigger || (bar_visible_for_hover && in_bar);
            if in_trigger && !was_in {
                raise_bar = true;
            }
        } else {
            self.in_raise_edge = false;
        }

        if !auto_hide {
            let frame_changed = self.progress < 1.0;
            self.progress = 1.0;
            self.want_visible = true;
            self.outside_elapsed = Duration::ZERO;
            return EdgeTickOutcome {
                frame_changed,
                raise_bar,
            };
        }

        let mut anim_dt = dt;
        if force_revealed || in_trigger || (self.progress > 0.05 && in_bar) {
            self.want_visible = true;
            self.outside_elapsed = Duration::ZERO;
        } else if self.want_visible {
            self.outside_elapsed = self.outside_elapsed.saturating_add(dt);
            if self.outside_elapsed >= AUTO_HIDE_DELAY {
                self.want_visible = false;
                anim_dt = self
                    .outside_elapsed
                    .saturating_sub(AUTO_HIDE_DELAY)
                    .min(dt);
            }
        }

        let prev = self.progress;
        if self.want_visible {
            if self.progress < 1.0 {
                let step = anim_dt.as_secs_f32() / AUTO_HIDE_IN_DURATION.as_secs_f32();
                self.progress = (self.progress + step).min(1.0);
            }
        } else if self.progress > 0.0 {
            let step = anim_dt.as_secs_f32() / AUTO_HIDE_OUT_DURATION.as_secs_f32();
            self.progress = (self.progress - step).max(0.0);
        }

        EdgeTickOutcome {
            frame_changed: (self.progress - prev).abs() > 1e-4,
            raise_bar,
        }
    }
}

fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

/// Computes the screen-edge hit rectangle along the Deskbar's span that
/// triggers Auto-Hide reveal or Auto-Raise.
pub fn edge_trigger_rect(
    base_bar: ScreenRect,
    screen: ScreenRect,
    pos: DeskbarPosition,
) -> ScreenRect {
    let sx = finite_or(screen.x, 0.0);
    let sy = finite_or(screen.y, 0.0);
    let sw = finite_or(screen.w, 1280.0).max(1.0);
    let sh = finite_or(screen.h, 800.0).max(1.0);
    let bx = finite_or(base_bar.x, sx);
    let by = finite_or(base_bar.y, sy);
    let bw = finite_or(base_bar.w, sw).max(0.0);
    let bh = finite_or(base_bar.h, 44.0).max(0.0);
    match pos {
        DeskbarPosition::Bottom => ScreenRect::new(
            bx,
            (sy + sh - EDGE_TRIGGER_PX).max(sy),
            bw,
            EDGE_TRIGGER_PX,
        ),
        DeskbarPosition::Top => ScreenRect::new(bx, sy, bw, EDGE_TRIGGER_PX),
        DeskbarPosition::LeftTop | DeskbarPosition::LeftBottom => {
            ScreenRect::new(sx, by, EDGE_TRIGGER_PX, bh)
        }
        DeskbarPosition::RightTop | DeskbarPosition::RightBottom => ScreenRect::new(
            (sx + sw - EDGE_TRIGGER_PX).max(sx),
            by,
            EDGE_TRIGGER_PX,
            bh,
        ),
    }
}

/// Computes the current native Deskbar frame for `reveal_eased` in `0.0..=1.0`,
/// sliding smoothly perpendicular to the docked screen edge until only
/// `AUTO_HIDE_STRIP_PX` remains visible on-screen.
pub fn compute_auto_hide_frame(
    base_bar: ScreenRect,
    screen: ScreenRect,
    pos: DeskbarPosition,
    reveal_eased: f32,
) -> ScreenRect {
    let sx = finite_or(screen.x, 0.0);
    let sy = finite_or(screen.y, 0.0);
    let sw = finite_or(screen.w, 1280.0).max(1.0);
    let sh = finite_or(screen.h, 800.0).max(1.0);
    let base = ScreenRect::new(
        finite_or(base_bar.x, sx),
        finite_or(base_bar.y, sy),
        finite_or(base_bar.w, 188.0).max(0.0),
        finite_or(base_bar.h, 44.0).max(0.0),
    );
    let r = if reveal_eased.is_finite() {
        reveal_eased.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let hidden = 1.0 - r;
    if hidden <= 1e-4 {
        return base;
    }
    let mut out = base;
    match pos {
        DeskbarPosition::Bottom => {
            let max_shift = (base.h - AUTO_HIDE_STRIP_PX).max(0.0);
            out.y = (base.y + max_shift * hidden).round();
            out.y = out.y.min(sy + sh - AUTO_HIDE_STRIP_PX);
        }
        DeskbarPosition::Top => {
            let max_shift = (base.h - AUTO_HIDE_STRIP_PX).max(0.0);
            out.y = (base.y - max_shift * hidden).round();
        }
        DeskbarPosition::LeftTop | DeskbarPosition::LeftBottom => {
            let max_shift = (base.w - AUTO_HIDE_STRIP_PX).max(0.0);
            out.x = (base.x - max_shift * hidden).round();
        }
        DeskbarPosition::RightTop | DeskbarPosition::RightBottom => {
            let max_shift = (base.w - AUTO_HIDE_STRIP_PX).max(0.0);
            out.x = (base.x + max_shift * hidden).round();
            out.x = out.x.min(sx + sw - AUTO_HIDE_STRIP_PX);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_hide_waits_grace_slides_off_edge_and_reveals_on_edge_hit() {
        let screen = ScreenRect::new(0.0, 0.0, 1920.0, 1080.0);
        let base = ScreenRect::new(0.0, 1036.0, 1920.0, 44.0);
        let mut ctrl = EdgeVisibilityController::new();

        // Pointer in middle of screen: stays visible during grace period (<450ms)
        let out0 = ctrl.tick(
            Duration::from_millis(200),
            true,
            false,
            true,
            false,
            Some((500.0, 500.0)),
            base,
            screen,
            DeskbarPosition::Bottom,
        );
        assert_eq!(out0, EdgeTickOutcome::default());
        assert!(!ctrl.is_hidden());

        // Past grace delay: starts sliding out
        let step = ctrl.tick(
            Duration::from_millis(300),
            true,
            false,
            true,
            false,
            Some((500.0, 500.0)),
            base,
            screen,
            DeskbarPosition::Bottom,
        );
        assert!(step.frame_changed && !step.raise_bar);
        assert!(ctrl.is_animating());

        // Complete hide animation
        ctrl.tick(
            Duration::from_millis(300),
            true,
            false,
            true,
            false,
            Some((500.0, 500.0)),
            base,
            screen,
            DeskbarPosition::Bottom,
        );
        assert!(ctrl.is_hidden());
        let hidden_frame =
            compute_auto_hide_frame(base, screen, DeskbarPosition::Bottom, ctrl.reveal_eased());
        assert!((hidden_frame.y - (1080.0 - AUTO_HIDE_STRIP_PX)).abs() < 1.0);

        // Pointer touches bottom 3px edge -> slides smoothly back in
        let reveal = ctrl.tick(
            Duration::from_millis(70),
            true,
            false,
            true,
            false,
            Some((600.0, 1078.0)),
            base,
            screen,
            DeskbarPosition::Bottom,
        );
        assert!(reveal.frame_changed);
        ctrl.tick(
            Duration::from_millis(120),
            true,
            false,
            true,
            false,
            Some((600.0, 1060.0)),
            base,
            screen,
            DeskbarPosition::Bottom,
        );
        assert!(!ctrl.is_hidden());
        assert!((ctrl.reveal_eased() - 1.0).abs() < 1e-3);
    }

    #[test]
    fn auto_hide_stays_revealed_when_popover_is_open() {
        let screen = ScreenRect::new(0.0, 0.0, 1920.0, 1080.0);
        let base = ScreenRect::new(0.0, 0.0, 1920.0, 44.0);
        let mut ctrl = EdgeVisibilityController::new();

        for _ in 0..10 {
            ctrl.tick(
                Duration::from_millis(200),
                true,
                false,
                true,
                true,
                Some((500.0, 500.0)),
                base,
                screen,
                DeskbarPosition::Top,
            );
        }
        assert!(!ctrl.is_hidden());
        assert_eq!(ctrl.reveal_eased(), 1.0);
    }

    #[test]
    fn auto_raise_triggers_once_per_edge_entry_when_not_always_on_top() {
        let screen = ScreenRect::new(0.0, 0.0, 1920.0, 1080.0);
        let base = ScreenRect::new(1732.0, 0.0, 188.0, 500.0);
        let mut ctrl = EdgeVisibilityController::new();

        // Outside -> Idle
        assert_eq!(
            ctrl.tick(
                Duration::from_millis(40),
                false,
                true,
                false,
                false,
                Some((900.0, 200.0)),
                base,
                screen,
                DeskbarPosition::RightTop,
            ),
            EdgeTickOutcome::default()
        );

        // Hits right screen edge -> raise_bar once
        let raised = ctrl.tick(
            Duration::from_millis(40),
            false,
            true,
            false,
            false,
            Some((1918.0, 200.0)),
            base,
            screen,
            DeskbarPosition::RightTop,
        );
        assert!(raised.raise_bar && !raised.frame_changed);

        // Staying on edge does not spam raise_bar
        assert_eq!(
            ctrl.tick(
                Duration::from_millis(40),
                false,
                true,
                false,
                false,
                Some((1918.0, 220.0)),
                base,
                screen,
                DeskbarPosition::RightTop,
            ),
            EdgeTickOutcome::default()
        );

        // When always_on_top is true, auto_raise never fires
        ctrl.reset_revealed();
        assert_eq!(
            ctrl.tick(
                Duration::from_millis(40),
                false,
                true,
                true,
                false,
                Some((1918.0, 200.0)),
                base,
                screen,
                DeskbarPosition::RightTop,
            ),
            EdgeTickOutcome::default()
        );
    }

    #[test]
    fn combined_auto_hide_and_auto_raise_both_fire_on_edge_entry_and_toggle_off_restores_frame() {
        let screen = ScreenRect::new(0.0, 0.0, 1920.0, 1080.0);
        let base = ScreenRect::new(0.0, 1036.0, 1920.0, 44.0);
        let mut ctrl = EdgeVisibilityController::new();

        // Hide completely while pointer is away
        ctrl.tick(
            Duration::from_millis(800),
            true,
            true,
            false,
            false,
            Some((500.0, 500.0)),
            base,
            screen,
            DeskbarPosition::Bottom,
        );
        assert!(ctrl.is_hidden());

        // Touch bottom edge -> emits BOTH frame_changed (reveal) AND raise_bar!
        let both = ctrl.tick(
            Duration::from_millis(50),
            true,
            true,
            false,
            false,
            Some((500.0, 1078.0)),
            base,
            screen,
            DeskbarPosition::Bottom,
        );
        assert!(both.frame_changed && both.raise_bar);

        // Disable auto_hide while partially hidden and pointer on edge -> never drops frame_changed
        let mut ctrl2 = EdgeVisibilityController::new();
        ctrl2.tick(
            Duration::from_millis(800),
            true,
            true,
            false,
            false,
            Some((500.0, 500.0)),
            base,
            screen,
            DeskbarPosition::Bottom,
        );
        let off = ctrl2.tick(
            Duration::from_millis(40),
            false,
            true,
            false,
            false,
            Some((500.0, 1078.0)),
            base,
            screen,
            DeskbarPosition::Bottom,
        );
        assert!(off.frame_changed && off.raise_bar);
        assert!(!ctrl2.is_hidden());
    }

    #[test]
    fn auto_hide_frame_leaves_trigger_strip_for_all_six_positions() {
        let screen = ScreenRect::new(0.0, 0.0, 1920.0, 1080.0);
        let cases = [
            (DeskbarPosition::Top, ScreenRect::new(0.0, 0.0, 1920.0, 44.0)),
            (
                DeskbarPosition::Bottom,
                ScreenRect::new(0.0, 1036.0, 1920.0, 44.0),
            ),
            (
                DeskbarPosition::LeftTop,
                ScreenRect::new(0.0, 0.0, 188.0, 400.0),
            ),
            (
                DeskbarPosition::RightTop,
                ScreenRect::new(1732.0, 0.0, 188.0, 400.0),
            ),
            (
                DeskbarPosition::LeftBottom,
                ScreenRect::new(0.0, 680.0, 188.0, 400.0),
            ),
            (
                DeskbarPosition::RightBottom,
                ScreenRect::new(1732.0, 680.0, 188.0, 400.0),
            ),
        ];
        for (pos, base) in cases {
            let f = compute_auto_hide_frame(base, screen, pos, 0.0);
            match pos {
                DeskbarPosition::Top => assert!((f.bottom() - AUTO_HIDE_STRIP_PX).abs() < 1.0),
                DeskbarPosition::Bottom => {
                    assert!((f.y - (screen.bottom() - AUTO_HIDE_STRIP_PX)).abs() < 1.0)
                }
                DeskbarPosition::LeftTop | DeskbarPosition::LeftBottom => {
                    assert!((f.right() - AUTO_HIDE_STRIP_PX).abs() < 1.0)
                }
                DeskbarPosition::RightTop | DeskbarPosition::RightBottom => {
                    assert!((f.x - (screen.right() - AUTO_HIDE_STRIP_PX)).abs() < 1.0)
                }
            }
        }
    }
}
