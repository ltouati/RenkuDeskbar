// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Crisp 4×4 supersampled anti-aliased vector icons for `RenkuDeskbar`,
//! including the tri-color RenkuOS leaf emblem, Wi-Fi RSSI 4-bar arc,
//! proportional Battery with charging bolt, Bluetooth, Volume, Control Center,
//! Notification Bell, Spotlight, Mission Control, Close, and 6-Position glyphs.

#![forbid(unsafe_code)]

use crate::position::DeskbarPosition;
use gpui::ImageSource;
use renku_kit::{AaCanvas, aa_cache_key, cached_aa_image};
use std::f32::consts::PI;

const ICON_CACHE_TAG: u32 = 0x5244_4201;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeskbarIcon {
    RenkuLeaf,
    Spotlight,
    MissionControl,
    /// `bars`: 0..=4 active Wi-Fi signal arcs (unfilled arcs rendered muted).
    Wifi { bars: u8, dim_rgb: u32 },
    Bluetooth { enabled: bool, dim_rgb: u32 },
    /// `level`: 0 = muted, 1 = low, 2 = medium, 3 = high.
    Volume { level: u8 },
    /// `percent`: 0..=100, `charging`: draws charging bolt.
    Battery { percent: u8, charging: bool, fill_rgb: u32 },
    ControlCenter,
    NotificationBell,
    Close,
    ChevronRight,
    ChevronLeft,
    Folder,
    PositionGlyph(DeskbarPosition),
    Power,
    Restart,
}

pub fn deskbar_icon_image(icon: DeskbarIcon, size_px: u32, fg_rgb: u32) -> ImageSource {
    let sz = size_px.clamp(12, 64);
    let key = aa_cache_key(ICON_CACHE_TAG, &(icon, sz, fg_rgb));
    ImageSource::Render(cached_aa_image(key, move || draw_icon(icon, sz, fg_rgb)))
}

fn draw_arc(
    c: &mut AaCanvas,
    center: (f32, f32),
    radius: f32,
    angles: (f32, f32),
    stroke: f32,
    rgb: u32,
) {
    let (cx, cy) = center;
    let (start_rad, end_rad) = angles;
    let steps = 20usize;
    for i in 0..steps {
        let t0 = i as f32 / steps as f32;
        let t1 = (i + 1) as f32 / steps as f32;
        let a0 = start_rad + (end_rad - start_rad) * t0;
        let a1 = start_rad + (end_rad - start_rad) * t1;
        c.stroke_line(
            cx + radius * a0.cos(),
            cy + radius * a0.sin(),
            cx + radius * a1.cos(),
            cy + radius * a1.sin(),
            stroke,
            rgb,
        );
    }
}

fn draw_rect_outline(c: &mut AaCanvas, x: f32, y: f32, w: f32, h: f32, stroke: f32, rgb: u32) {
    c.stroke_line(x, y, x + w, y, stroke, rgb);
    c.stroke_line(x + w, y, x + w, y + h, stroke, rgb);
    c.stroke_line(x + w, y + h, x, y + h, stroke, rgb);
    c.stroke_line(x, y + h, x, y, stroke, rgb);
}

fn fill_rect(c: &mut AaCanvas, x: f32, y: f32, w: f32, h: f32, rgb: u32) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    c.fill_triangle((x, y), (x + w, y), (x + w, y + h), rgb);
    c.fill_triangle((x, y), (x + w, y + h), (x, y + h), rgb);
}

fn draw_icon(icon: DeskbarIcon, size_px: u32, fg: u32) -> AaCanvas {
    let mut c = AaCanvas::new(size_px, size_px, 0x000000, 0);
    let s = size_px as f32;
    let cx = s * 0.5;
    let cy = s * 0.5;
    let stroke = (s * 0.095).clamp(1.25, 2.2);

    match icon {
        DeskbarIcon::RenkuLeaf => {
            // Iconic Haiku/RenkuOS tri-petal leaf mark (emerald green, amber gold, ruby coral)
            let green = 0x3FB950;
            let gold = 0xFFCB00;
            let coral = 0xEA5B48;
            let teal = 0x2F81F7;
            // Center stem
            c.stroke_line(cx, s * 0.84, cx, s * 0.40, stroke * 1.15, green);
            // Left teal/green leaf
            c.fill_circle(s * 0.30, s * 0.44, s * 0.17, green);
            c.fill_circle(s * 0.36, s * 0.34, s * 0.12, teal);
            // Top gold leaf
            c.fill_circle(cx, s * 0.28, s * 0.18, gold);
            // Right coral leaf
            c.fill_circle(s * 0.70, s * 0.46, s * 0.17, coral);
            // Subtle center bud highlight
            c.fill_circle(cx, s * 0.48, s * 0.10, 0xFFFFFF);
        }
        DeskbarIcon::Spotlight => {
            let r = s * 0.25;
            let lx = s * 0.43;
            let ly = s * 0.43;
            draw_arc(&mut c, (lx, ly), r, (0.0, 2.0 * PI), stroke, fg);
            let off = r * 0.72;
            c.stroke_line(lx + off, ly + off, s * 0.83, s * 0.83, stroke * 1.15, fg);
        }
        DeskbarIcon::MissionControl => {
            let pad = s * 0.16;
            let gap = s * 0.11;
            let tile = (s - pad * 2.0 - gap) * 0.5;
            let t = (s * 0.085).clamp(1.2, 2.0);
            for (gx, gy) in [
                (pad, pad),
                (pad + tile + gap, pad),
                (pad, pad + tile + gap),
                (pad + tile + gap, pad + tile + gap),
            ] {
                draw_rect_outline(&mut c, gx, gy, tile, tile, t, fg);
            }
        }
        DeskbarIcon::Wifi { bars, dim_rgb } => {
            let ox = cx;
            let oy = s * 0.79;
            let dot_col = if bars >= 1 { fg } else { dim_rgb };
            c.fill_circle(ox, oy, (s * 0.075).clamp(1.2, 2.5), dot_col);
            let radii = [s * 0.22, s * 0.39, s * 0.56];
            for (idx, r) in radii.iter().enumerate() {
                let threshold = (idx as u8) + 2;
                let col = if bars >= threshold { fg } else { dim_rgb };
                draw_arc(&mut c, (ox, oy), *r, (-PI * 0.76, -PI * 0.24), stroke, col);
            }
        }
        DeskbarIcon::Bluetooth { enabled, dim_rgb } => {
            let col = if enabled { fg } else { dim_rgb };
            let mid_x = cx;
            let top_y = s * 0.16;
            let bot_y = s * 0.84;
            let rx = s * 0.73;
            let lx = s * 0.28;
            let q1 = s * 0.33;
            let q3 = s * 0.67;
            c.stroke_line(mid_x, top_y, mid_x, bot_y, stroke, col);
            c.stroke_line(mid_x, top_y, rx, q1, stroke, col);
            c.stroke_line(rx, q1, lx, q3, stroke, col);
            c.stroke_line(mid_x, bot_y, rx, q3, stroke, col);
            c.stroke_line(rx, q3, lx, q1, stroke, col);
        }
        DeskbarIcon::Volume { level } => {
            // Speaker body
            fill_rect(&mut c, s * 0.16, s * 0.38, s * 0.16, s * 0.24, fg);
            c.stroke_line(s * 0.30, s * 0.38, s * 0.50, s * 0.22, stroke * 1.1, fg);
            c.stroke_line(s * 0.50, s * 0.22, s * 0.50, s * 0.78, stroke * 1.1, fg);
            c.stroke_line(s * 0.50, s * 0.78, s * 0.30, s * 0.62, stroke * 1.1, fg);
            if level == 0 {
                c.stroke_line(s * 0.62, s * 0.36, s * 0.86, s * 0.64, stroke, 0xE5534B);
                c.stroke_line(s * 0.86, s * 0.36, s * 0.62, s * 0.64, stroke, 0xE5534B);
            } else {
                if level >= 1 {
                    draw_arc(&mut c, (s * 0.52, cy), s * 0.16, (-0.75, 0.75), stroke, fg);
                }
                if level >= 2 {
                    draw_arc(&mut c, (s * 0.52, cy), s * 0.29, (-0.82, 0.82), stroke, fg);
                }
            }
        }
        DeskbarIcon::Battery {
            percent,
            charging,
            fill_rgb,
        } => {
            let bx = s * 0.10;
            let by = s * 0.27;
            let bw = s * 0.72;
            let bh = s * 0.46;
            draw_rect_outline(&mut c, bx, by, bw, bh, stroke * 0.9, fg);
            // Positive terminal nub
            fill_rect(&mut c, bx + bw + 1.0, s * 0.40, s * 0.08, s * 0.20, fg);
            // Proportional fill bar
            let inner_pad = (stroke * 1.2).max(2.0);
            let max_fill = (bw - inner_pad * 2.0).max(1.0);
            let frac = (percent.min(100) as f32) / 100.0;
            let fill_w = (max_fill * frac).max(if percent > 0 { 1.5 } else { 0.0 });
            if fill_w > 0.0 {
                fill_rect(
                    &mut c,
                    bx + inner_pad,
                    by + inner_pad,
                    fill_w,
                    (bh - inner_pad * 2.0).max(2.0),
                    fill_rgb,
                );
            }
            if charging {
                // Crisp lightning bolt in center
                let bolt = 0xFFCB00;
                c.stroke_line(s * 0.50, s * 0.22, s * 0.39, s * 0.51, stroke, bolt);
                c.stroke_line(s * 0.39, s * 0.51, s * 0.53, s * 0.51, stroke, bolt);
                c.stroke_line(s * 0.53, s * 0.51, s * 0.43, s * 0.78, stroke, bolt);
            }
        }
        DeskbarIcon::ControlCenter => {
            // Classic twin macOS/RenkuOS horizontal pill toggles
            let y1 = s * 0.32;
            let y2 = s * 0.68;
            let x0 = s * 0.18;
            let x1 = s * 0.82;
            let r = s * 0.13;
            c.stroke_line(x0, y1, x1, y1, stroke, fg);
            c.fill_circle(s * 0.34, y1, r, fg);
            c.stroke_line(x0, y2, x1, y2, stroke, fg);
            c.fill_circle(s * 0.66, y2, r, fg);
        }
        DeskbarIcon::NotificationBell => {
            draw_arc(&mut c, (cx, s * 0.46), s * 0.24, (PI, 2.0 * PI), stroke, fg);
            c.stroke_line(cx - s * 0.24, s * 0.46, cx - s * 0.30, s * 0.68, stroke, fg);
            c.stroke_line(cx + s * 0.24, s * 0.46, cx + s * 0.30, s * 0.68, stroke, fg);
            c.stroke_line(cx - s * 0.34, s * 0.68, cx + s * 0.34, s * 0.68, stroke, fg);
            c.fill_circle(cx, s * 0.80, (s * 0.08).clamp(1.3, 2.6), fg);
        }
        DeskbarIcon::Close => {
            let p0 = s * 0.26;
            let p1 = s * 0.74;
            c.stroke_line(p0, p0, p1, p1, stroke, fg);
            c.stroke_line(p1, p0, p0, p1, stroke, fg);
        }
        DeskbarIcon::ChevronRight => {
            c.stroke_line(s * 0.36, s * 0.24, s * 0.66, cy, stroke, fg);
            c.stroke_line(s * 0.66, cy, s * 0.36, s * 0.76, stroke, fg);
        }
        DeskbarIcon::ChevronLeft => {
            c.stroke_line(s * 0.64, s * 0.24, s * 0.34, cy, stroke, fg);
            c.stroke_line(s * 0.34, cy, s * 0.64, s * 0.76, stroke, fg);
        }
        DeskbarIcon::Folder => {
            let tab_w = s * 0.38;
            let tab_h = s * 0.14;
            let x0 = s * 0.12;
            let y0 = s * 0.22;
            let w = s * 0.76;
            let h = s * 0.56;
            fill_rect(&mut c, x0, y0, tab_w, tab_h + 2.0, fg);
            fill_rect(&mut c, x0, y0 + tab_h, w, h - tab_h, fg);
            draw_rect_outline(&mut c, x0, y0 + tab_h, w, h - tab_h, stroke * 0.7, 0xA87C00);
        }
        DeskbarIcon::PositionGlyph(pos) => {
            let pad = s * 0.12;
            let w = s - pad * 2.0;
            let h = s * 0.68;
            let y0 = (s - h) * 0.5;
            draw_rect_outline(&mut c, pad, y0, w, h, stroke * 0.85, fg);
            let accent = 0x336698;
            match pos {
                DeskbarPosition::Top => {
                    fill_rect(&mut c, pad + 1.5, y0 + 1.5, w - 3.0, h * 0.25, accent)
                }
                DeskbarPosition::Bottom => {
                    fill_rect(&mut c, pad + 1.5, y0 + h * 0.75 - 1.5, w - 3.0, h * 0.25, accent)
                }
                DeskbarPosition::LeftTop => {
                    fill_rect(&mut c, pad + 1.5, y0 + 1.5, w * 0.28, h * 0.60, accent)
                }
                DeskbarPosition::RightTop => {
                    fill_rect(&mut c, pad + w * 0.72 - 1.5, y0 + 1.5, w * 0.28, h * 0.60, accent)
                }
                DeskbarPosition::LeftBottom => {
                    fill_rect(&mut c, pad + 1.5, y0 + h * 0.40 - 1.5, w * 0.28, h * 0.60, accent)
                }
                DeskbarPosition::RightBottom => fill_rect(
                    &mut c,
                    pad + w * 0.72 - 1.5,
                    y0 + h * 0.40 - 1.5,
                    w * 0.28,
                    h * 0.60,
                    accent,
                ),
            }
        }
        DeskbarIcon::Power => {
            draw_arc(&mut c, (cx, cy + s * 0.04), s * 0.28, (-PI * 0.30, PI * 1.30), stroke, fg);
            c.stroke_line(cx, s * 0.16, cx, cy, stroke, fg);
        }
        DeskbarIcon::Restart => {
            draw_arc(&mut c, (cx, cy), s * 0.28, (-PI * 0.75, PI * 0.85), stroke, fg);
            c.stroke_line(cx + s * 0.14, s * 0.18, cx + s * 0.30, s * 0.32, stroke, fg);
            c.stroke_line(cx + s * 0.12, s * 0.34, cx + s * 0.30, s * 0.32, stroke, fg);
        }
    }
    c
}

/// Converts Wi-Fi signal percentage (`0..=100`) to `0..=4` active bars so 74%
/// lights 3 bars and dims the 4th (consistent with RenkuControlCenter).
pub fn wifi_bars_from_percent(connected: bool, quality_pct: u8) -> u8 {
    if !connected {
        return 0;
    }
    if quality_pct >= 80 {
        4
    } else if quality_pct >= 55 {
        3
    } else if quality_pct >= 30 {
        2
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wifi_bars_leave_fourth_bar_dimmed_at_74_percent() {
        assert_eq!(wifi_bars_from_percent(false, 95), 0);
        assert_eq!(wifi_bars_from_percent(true, 15), 1);
        assert_eq!(wifi_bars_from_percent(true, 45), 2);
        assert_eq!(wifi_bars_from_percent(true, 74), 3);
        assert_eq!(wifi_bars_from_percent(true, 88), 4);
    }
}
