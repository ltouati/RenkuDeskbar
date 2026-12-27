// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Pure, testable macOS-style animation helpers for RenkuDeskbar:
//! density-aware Dock launch bounce keyframes, bounded LRU launch-bounce
//! tracking, collision-free GPUI element keys, and smooth highlight timings.

#![forbid(unsafe_code)]

use crate::position::{DensityMetrics, DeskbarPosition, vertical_pin_tile_width};
use gpui::{Styled, px};
use renku_kit::animation::{Curve, KeyframeTimeline, ms};
use std::collections::{HashMap, HashSet, VecDeque};

/// Maximum tracked app keys in [`LaunchBounceTracker`] (matches
/// `MAX_PINNED_APPS`, preventing unbounded growth across long sessions).
pub const MAX_LAUNCH_BOUNCE_ENTRIES: usize = 64;
/// Smooth highlight fade duration (in ms) for menu button and running pills.
pub const DESKBAR_HIGHLIGHT_MS: u64 = 125;
/// Smooth track transition duration (in ms) for menu toggle switches.
pub const DESKBAR_TOGGLE_MS: u64 = 140;
/// Smooth appear duration (in ms) for status feedback banners in preferences.
pub const DESKBAR_FEEDBACK_MS: u64 = 140;
/// Smooth fade duration (in ms) for preference selection cards.
pub const PREFS_CARD_FADE_MS: u64 = 150;

/// Namespaced stable animation key identifying an application independently of
/// its current slice index (`sig:` vs `path:` prevents cross-namespace
/// collisions). Returns an empty string when both inputs are blank.
pub fn app_anim_key(signature: &str, path: &str) -> String {
    let trimmed_sig = signature.trim();
    if !trimmed_sig.is_empty() {
        format!("sig:{}", trimmed_sig.to_ascii_lowercase())
    } else {
        let trimmed_path = path.trim();
        if !trimmed_path.is_empty() {
            format!("path:{trimmed_path}")
        } else {
            String::new()
        }
    }
}

/// Produces a guaranteed-unique per-render GPUI element key, falling back to
/// `fallback` when both signature and path are blank and appending `#{n}` if
/// duplicate entries ever appear in the same list.
pub fn unique_anim_key(
    seen: &mut HashMap<String, usize>,
    signature: &str,
    path: &str,
    fallback: &str,
) -> String {
    let key = app_anim_key(signature, path);
    let base = if key.is_empty() {
        fallback.to_string()
    } else {
        key
    };
    let occ = seen.entry(base.clone()).or_insert(0);
    let cur = *occ;
    *occ += 1;
    if cur == 0 {
        base
    } else {
        format!("{base}#{cur}")
    }
}

/// Portable, collision-free `u64` GPUI element ID for FFI `i32` window tokens
/// (avoids `i32 -> usize` sign-extension across 32/64-bit targets and
/// disambiguates duplicate sentinel tokens).
pub fn unique_window_token_id(seen: &mut HashMap<u32, usize>, token: i32) -> u64 {
    let bits = token as u32;
    let occ = seen.entry(bits).or_insert(0);
    let cur = *occ;
    *occ += 1;
    ((cur as u64) << 32) | u64::from(bits)
}

/// Returns an identical RGB color with zero alpha so transparent-to-tinted
/// background fades never dip through dark gray/black mid-transition.
#[inline]
pub const fn transparent_matching(rgba_hex: u32) -> u32 {
    rgba_hex & 0xFFFF_FF00
}

/// Bounded LRU tracker storing per-app launch-bounce trigger generations.
///
/// Generation `0` means the app has not been launched during this session
/// (so icons sit statically on mount); calling [`Self::trigger`] bumps the
/// app's non-zero generation so its keyframe bounce replays crisply.
#[derive(Debug, Default, Clone)]
pub struct LaunchBounceTracker {
    gens: HashMap<String, u64>,
    order: VecDeque<String>,
}

impl LaunchBounceTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Triggers a launch bounce for `(signature, path)` and returns the new
    /// non-zero trigger generation (`0` if both inputs are blank).
    pub fn trigger(&mut self, signature: &str, path: &str) -> u64 {
        let key = app_anim_key(signature, path);
        if key.is_empty() {
            return 0;
        }
        if let Some(slot_gen) = self.gens.get_mut(&key) {
            let next = slot_gen.wrapping_add(1);
            *slot_gen = if next == 0 { 1 } else { next };
            // Promote to MRU so active pinned apps are never evicted early.
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
            self.order.push_back(key);
            return *slot_gen;
        }
        while self.gens.len() >= MAX_LAUNCH_BOUNCE_ENTRIES {
            if let Some(oldest) = self.order.pop_front() {
                self.gens.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.gens.insert(key, 1);
        1
    }

    /// Removes entries not present in `live_keys` (called after pin mutations
    /// so unpinned apps never linger or crowd out mounted pinned apps).
    pub fn prune_to_keys(&mut self, live_keys: &HashSet<String>) {
        self.gens.retain(|k, _| live_keys.contains(k));
        self.order.retain(|k| live_keys.contains(k));
    }

    /// Clears a bounce entry only if its stored generation still matches
    /// `expected_gen` (used when an async background launch fails without
    /// clobbering a newer user click).
    pub fn clear_if_gen(&mut self, signature: &str, path: &str, expected_gen: u64) {
        if expected_gen == 0 {
            return;
        }
        let key = app_anim_key(signature, path);
        if key.is_empty() {
            return;
        }
        if self.gens.get(&key).copied() == Some(expected_gen) {
            self.gens.remove(&key);
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
        }
    }

    /// Returns the current launch-bounce generation (`0` if never launched).
    pub fn generation_for(&self, signature: &str, path: &str) -> u64 {
        let key = app_anim_key(signature, path);
        if key.is_empty() {
            return 0;
        }
        self.gens.get(&key).copied().unwrap_or(0)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.gens.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.gens.is_empty()
    }
}

/// Returns the density-clamped, edge-aware peak `(dx, dy)` launch bounce
/// vector moving away from the Deskbar's screen edge without clipping inside
/// the bar's bounds or overlapping adjacent vertical tiles / active pills.
pub fn launch_bounce_peak_for(pos: DeskbarPosition, dm: DensityMetrics) -> (f32, f32) {
    match pos {
        DeskbarPosition::Bottom => {
            let headroom = ((dm.bar_h - 2.0 - dm.pin_icon) * 0.5).clamp(4.0, 7.5);
            (0.0, -headroom)
        }
        DeskbarPosition::Top => {
            // Leave extra bottom clearance above the 3px active-app indicator.
            let headroom = ((dm.bar_h - 6.0 - dm.pin_icon) * 0.5).clamp(3.0, 5.5);
            (0.0, headroom)
        }
        DeskbarPosition::LeftTop | DeskbarPosition::LeftBottom => {
            let v_tile_w = vertical_pin_tile_width(dm.vert_w);
            let v_icon = dm.pin_icon.min(v_tile_w - 8.0).max(18.0);
            let headroom = ((v_tile_w - v_icon) * 0.5).clamp(3.0, 5.5);
            (headroom, 0.0)
        }
        DeskbarPosition::RightTop | DeskbarPosition::RightBottom => {
            let v_tile_w = vertical_pin_tile_width(dm.vert_w);
            let v_icon = dm.pin_icon.min(v_tile_w - 8.0).max(18.0);
            let headroom = ((v_tile_w - v_icon) * 0.5).clamp(3.0, 5.5);
            (-headroom, 0.0)
        }
    }
}

/// Builds a crisp 2-hop macOS Dock launch bounce keyframe timeline anchored at
/// `(0.0, 0.0)` and returning cleanly to `(0.0, 0.0)` over `540 ms`.
pub fn launch_bounce_timeline(
    pos: DeskbarPosition,
    dm: DensityMetrics,
) -> KeyframeTimeline<(f32, f32)> {
    let (px_x, px_y) = launch_bounce_peak_for(pos, dm);
    let hop2 = (px_x * 0.58, px_y * 0.58);
    KeyframeTimeline::new((0.0_f32, 0.0_f32))
        .then((px_x, px_y), ms(130), Curve::EaseOutCubic)
        .then((0.0, 0.0), ms(140), Curve::EaseInQuad)
        .then(hop2, ms(120), Curve::EaseOutCubic)
        .then((0.0, 0.0), ms(150), Curve::EaseOutCubic)
}

/// Applies a bounce offset only when non-zero so settled icons add zero
/// relative-positioning overhead.
#[inline]
pub fn apply_bounce_offset<E: Styled>(el: E, (dx, dy): (f32, f32)) -> E {
    if dx.abs() < 0.01 && dy.abs() < 0.01 {
        el
    } else {
        el.relative().left(px(dx)).top(px(dy))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::position::DeskbarDensity;
    use std::time::Duration;

    #[test]
    fn launch_bounce_peak_fits_within_bar_headroom_for_every_position_and_density() {
        for density in DeskbarDensity::ALL {
            let dm = density.metrics();
            let horiz_headroom = (dm.bar_h - 2.0 - dm.pin_icon) * 0.5;
            let (bx, by) = launch_bounce_peak_for(DeskbarPosition::Bottom, dm);
            assert_eq!(bx, 0.0);
            assert!(by < 0.0 && by.abs() <= horiz_headroom + 0.01);

            let (tx, ty) = launch_bounce_peak_for(DeskbarPosition::Top, dm);
            assert_eq!(tx, 0.0);
            assert!(ty > 0.0 && ty <= (dm.bar_h - 6.0 - dm.pin_icon) * 0.5 + 0.01);

            let v_tile_w = vertical_pin_tile_width(dm.vert_w);
            let v_icon = dm.pin_icon.min(v_tile_w - 8.0).max(18.0);
            let v_headroom = (v_tile_w - v_icon) * 0.5;
            for pos in [DeskbarPosition::LeftTop, DeskbarPosition::LeftBottom] {
                let (lx, ly) = launch_bounce_peak_for(pos, dm);
                assert_eq!(ly, 0.0);
                assert!(lx > 0.0 && lx <= v_headroom + 0.01);
            }
            for pos in [DeskbarPosition::RightTop, DeskbarPosition::RightBottom] {
                let (rx, ry) = launch_bounce_peak_for(pos, dm);
                assert_eq!(ry, 0.0);
                assert!(rx < 0.0 && rx.abs() <= v_headroom + 0.01);
            }
        }
    }

    #[test]
    fn launch_bounce_timeline_starts_and_settles_at_origin_with_two_hops() {
        let dm = DeskbarDensity::Standard.metrics();
        let (_, peak_y) = launch_bounce_peak_for(DeskbarPosition::Bottom, dm);
        let tl = launch_bounce_timeline(DeskbarPosition::Bottom, dm);
        assert_eq!(tl.start_value(), (0.0, 0.0));
        assert_eq!(tl.end_value(), (0.0, 0.0));
        assert_eq!(tl.total_duration(), ms(540));

        let (x0, y0) = tl.sample(Duration::ZERO);
        assert!(x0.abs() < 1e-4 && y0.abs() < 1e-4);

        let (x_peak1, y_peak1) = tl.sample(ms(130));
        assert!(x_peak1.abs() < 1e-4);
        assert!((y_peak1 - peak_y).abs() < 0.05);

        let (_, y_ground) = tl.sample(ms(270));
        assert!(y_ground.abs() < 0.05);

        let (_, y_peak2) = tl.sample(ms(390));
        assert!(y_peak2 < -2.0 && y_peak2 > peak_y);

        let (x_end, y_end) = tl.sample(ms(540));
        assert!(x_end.abs() < 1e-4 && y_end.abs() < 1e-4);
    }

    #[test]
    fn app_anim_key_namespaces_sig_vs_path_and_unique_key_disambiguates_collisions() {
        assert_ne!(
            app_anim_key("/boot/system/apps/foo", ""),
            app_anim_key("", "/boot/system/apps/foo")
        );
        assert_eq!(app_anim_key("  ", "\t"), "");

        let mut seen = HashMap::new();
        let k1 = unique_anim_key(&mut seen, "", "", "team:10");
        let k2 = unique_anim_key(&mut seen, "", "", "team:11");
        let k3 = unique_anim_key(&mut seen, "app/x", "", "team:12");
        let k4 = unique_anim_key(&mut seen, "APP/X", "", "team:13");
        assert_eq!(k1, "team:10");
        assert_eq!(k2, "team:11");
        assert_eq!(k3, "sig:app/x");
        assert_eq!(k4, "sig:app/x#1");

        let mut tok_seen = HashMap::new();
        let t1 = unique_window_token_id(&mut tok_seen, -1);
        let t2 = unique_window_token_id(&mut tok_seen, -1);
        let t3 = unique_window_token_id(&mut tok_seen, 42);
        assert_ne!(t1, t2);
        assert_ne!(t1, t3);
        assert_eq!(t1, u64::from(u32::MAX));
    }

    #[test]
    fn launch_bounce_tracker_uses_lru_eviction_and_prunes_unpinned_apps() {
        let mut tracker = LaunchBounceTracker::new();
        assert_eq!(tracker.trigger("", ""), 0);
        assert_eq!(tracker.generation_for("", ""), 0);

        assert_eq!(
            tracker.trigger("application/x-vnd.Be-TRAK", "/boot/system/Tracker"),
            1
        );
        assert_eq!(
            tracker.trigger("application/x-vnd.old", ""),
            1
        );
        // Re-triggering Tracker promotes it to MRU ahead of `old`.
        assert_eq!(
            tracker.trigger("APPLICATION/X-VND.BE-TRAK", "/other/path"),
            2
        );

        for i in 0..(MAX_LAUNCH_BOUNCE_ENTRIES - 1) {
            assert_eq!(tracker.trigger(&format!("application/x-vnd.test-{i}"), ""), 1);
        }
        assert_eq!(tracker.len(), MAX_LAUNCH_BOUNCE_ENTRIES);
        // `old` was LRU and evicted; Tracker stayed alive due to MRU promotion!
        assert_eq!(tracker.generation_for("application/x-vnd.old", ""), 0);
        assert_eq!(
            tracker.generation_for("application/x-vnd.Be-TRAK", ""),
            2
        );

        // Pruning to live pinned keys drops everything else cleanly.
        let mut live = HashSet::new();
        live.insert(app_anim_key("application/x-vnd.Be-TRAK", ""));
        tracker.prune_to_keys(&live);
        assert_eq!(tracker.len(), 1);
        assert!(!tracker.is_empty());
        assert_eq!(
            tracker.generation_for("application/x-vnd.Be-TRAK", ""),
            2
        );
    }

    #[test]
    fn transparent_matching_preserves_rgb_and_zeroes_alpha() {
        assert_eq!(transparent_matching(0x3366_9829), 0x3366_9800);
        assert_eq!(transparent_matching(0xFFFF_FF2E), 0xFFFF_FF00);
    }

    #[test]
    fn launch_bounce_tracker_clear_only_clears_matching_generation() {
        let mut tracker = LaunchBounceTracker::new();
        let g1 = tracker.trigger("application/x-vnd.Be-TRAK", "/boot/system/Tracker");
        assert_eq!(g1, 1);
        // Stale clear from an older generation does not wipe a newer re-click bounce
        let g2 = tracker.trigger("application/x-vnd.Be-TRAK", "/boot/system/Tracker");
        assert_eq!(g2, 2);
        tracker.clear_if_gen("application/x-vnd.Be-TRAK", "/boot/system/Tracker", g1);
        assert_eq!(
            tracker.generation_for("application/x-vnd.Be-TRAK", "/boot/system/Tracker"),
            2
        );
        // Matching generation clears cleanly
        tracker.clear_if_gen("application/x-vnd.Be-TRAK", "/boot/system/Tracker", g2);
        assert_eq!(
            tracker.generation_for("application/x-vnd.Be-TRAK", "/boot/system/Tracker"),
            0
        );
        assert!(tracker.is_empty());
    }
}
