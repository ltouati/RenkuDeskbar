// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! RenkuOS Deskbar Preferences preflet (`/boot/system/preferences/RenkuDeskbar`)
//! built on `renku-kit` (authentic Haiku `BTabView`, `BCheckBox`, `BButton`,
//! `HaikuControlLook`) with demand-driven 0% idle CPU and instant live reload
//! of running `RenkuDeskbar`.

#![forbid(unsafe_code)]

use gpui::{
    AppContext, Application, Bounds, Context, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Render, SharedString,
    Styled, TitlebarOptions, Window, WindowBounds, WindowOptions, div, img, px, rgb, size,
};
use gpui_renku::RenkuPlatform;
use renku_deskbar::autostart::{
    default_launch_override_path, is_boot_autostart_enabled, set_boot_autostart,
};
use renku_deskbar::bridge::{self, DeskbarRuntimeStatus, TrayStatus};
use renku_deskbar::deskbar_anim::{DESKBAR_FEEDBACK_MS, PREFS_CARD_FADE_MS};
use renku_deskbar::i18n::Catalog;
use renku_deskbar::icons::{DeskbarIcon, deskbar_icon_image};
use renku_deskbar::pinned::PinnedStore;
use renku_deskbar::position::{DeskbarDensity, DeskbarPosition, DeskbarSettings};
use renku_kit::animation::{Edge, Motion, RenkuAnimateExt, Transition, ms};
use renku_kit::{
    B_DARKEN_2_TINT, ButtonStyle, ControlLookMetrics, HaikuTheme, TabViewState, renku_box,
    renku_button, renku_checkbox, renku_group_frame, renku_separator, renku_tab_view,
    renku_tab_view_animated, tint_color,
};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

const PREFS_SIGNATURE: &str = "application/x-vnd.RenkuOS-DeskbarPrefs";
const MIN_PREFS_WINDOW_WIDTH: f32 = 620.0;
const MIN_PREFS_WINDOW_HEIGHT: f32 = 620.0;
const STATUS_ACTIVE_GREEN: u32 = 0x3FB950;
const STATUS_CLASSIC_AMBER: u32 = 0xD99B00;
const STATUS_OFFLINE_GRAY: u32 = 0x8A94A6;
const ERROR_BORDER_RED: u32 = 0xC93B34;
const ERROR_TEXT_LIGHT: u32 = 0x9B1C1C;
const ERROR_BG_LIGHT: u32 = 0xFDECEC;
const ERROR_BG_DARK: u32 = 0x452224;
const MAX_HEADLESS_FRAMES: u32 = 300;

/// Spatial 2×3 layout matching screen corners (top row left-to-right, bottom row left-to-right).
const POSITION_GRID_ROWS: [[DeskbarPosition; 3]; 2] = [
    [
        DeskbarPosition::LeftTop,
        DeskbarPosition::Top,
        DeskbarPosition::RightTop,
    ],
    [
        DeskbarPosition::LeftBottom,
        DeskbarPosition::Bottom,
        DeskbarPosition::RightBottom,
    ],
];

fn parse_tab_arg(raw: &str) -> usize {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "clock" | "startup" | "boot" => 1,
        _ => 0,
    }
}

fn format_clock_preview(tray: &TrayStatus, show_seconds: bool) -> String {
    if show_seconds {
        format!("{:02}:{:02}:{:02}", tray.hour, tray.minute, tray.second)
    } else {
        format!("{:02}:{:02}", tray.hour, tray.minute)
    }
}

fn parse_headless_frames(raw: &str) -> u32 {
    raw.parse::<u32>()
        .unwrap_or(10)
        .clamp(1, MAX_HEADLESS_FRAMES)
}

fn should_print_help(args: &[OsString]) -> bool {
    args.iter()
        .skip(1)
        .any(|a| matches!(a.to_str(), Some("-h" | "--help")))
}

fn prefs_help_text() -> &'static str {
    concat!(
        "Usage: RenkuDeskbar [OPTIONS]\n",
        "\n",
        "Options:\n",
        "  -h, --help                   Show this help message and exit\n",
        "  --tab <0|1|layout|clock|startup|boot>\n",
        "                               Select the initial preferences tab\n",
        "  --appearance <dark|light>    Override light or dark appearance (preserves system font metrics)\n",
        "  --locale <en|fr|de|es|ja>    Override UI language\n",
        "  --headless-frames <N>        Render N headless frames and exit\n",
    )
}

/// Resolves the active `HaikuTheme` for Deskbar Preferences, preserving the live
/// system font sizes and `ControlLook` metrics whenever `--appearance dark|light`
/// overrides the color palette so HiDPI scaling (e.g. 18 pt) is never lost.
fn resolve_prefs_theme(system: &HaikuTheme, appearance_override: Option<bool>) -> HaikuTheme {
    let mut theme = match appearance_override {
        Some(true) => HaikuTheme::dark(),
        Some(false) => HaikuTheme::light(),
        None => *system,
    };
    if appearance_override.is_some() {
        theme.plain_font_size = system.plain_font_size;
        theme.bold_font_size = system.bold_font_size;
        theme.fixed_font_size = system.fixed_font_size;
        theme.menu_font_size = system.menu_font_size;
        theme.double_arrows = system.double_arrows;
        theme.proportional_scrollbar = system.proportional_scrollbar;
        theme.knob_style = system.knob_style;
        theme.min_knob_size = system.min_knob_size;
        theme.zsnake_menus = system.zsnake_menus;
        theme.control_look = system.control_look;
        theme.subpixel_antialiasing = system.subpixel_antialiasing;
        theme.hinting_mode = system.hinting_mode;
        theme.average_weight = system.average_weight;
        theme.subpixel_ordering_regular = system.subpixel_ordering_regular;
    }
    theme
}

fn prefs_ui_scale(theme: &HaikuTheme) -> f32 {
    let fs = if theme.plain_font_size.is_finite() {
        theme.plain_font_size.clamp(8.0, 72.0)
    } else {
        12.0
    };
    (fs / 12.0).max(1.0)
}

fn position_card_height(m: &ControlLookMetrics) -> f32 {
    (m.plain_font + 28.0).ceil()
}

fn position_group_height(m: &ControlLookMetrics) -> f32 {
    // 24px box padding + title + 10px gap + 2 card rows + 8px row gap + 10px frame border/slack
    (24.0 + m.plain_font * 1.45 + 10.0 + 2.0 * position_card_height(m) + 8.0 + 10.0).ceil()
}

fn density_card_height(m: &ControlLookMetrics) -> f32 {
    (m.plain_font + 22.0).ceil()
}

fn density_group_height(m: &ControlLookMetrics) -> f32 {
    (24.0 + m.plain_font * 1.45 + 10.0 + density_card_height(m) + 10.0).ceil()
}

fn clock_group_height(m: &ControlLookMetrics) -> f32 {
    (24.0 + m.plain_font * 1.45 + 10.0 + 2.0 * (m.plain_font + 14.0) + 18.0).ceil()
}

/// Computes the vertical height needed by either tab plus the feedback banner
/// from live `ControlLookMetrics` so larger system fonts never clip controls.
fn required_window_height(m: &ControlLookMetrics, has_feedback: bool) -> f32 {
    let outer_pad = 2.0 * m.window_spacing;
    let tab_bar_h = (m.plain_font + 18.0).ceil();
    let tab_inner_pad = 2.0 * m.window_spacing + 8.0;
    let feedback_h = if has_feedback {
        (m.sub_font * 1.5 + 18.0 + 8.0).ceil()
    } else {
        0.0
    };
    let pos_group_h = position_group_height(m);
    let dens_group_h = density_group_height(m);
    let behavior_group_h = (24.0
        + m.plain_font * 1.45
        + 5.0 * (m.plain_font + 14.0)
        + 2.0 * (m.sub_font * 1.6)
        + m.button_height
        + 76.0)
        .ceil();
    let layout_tab_h = pos_group_h + 10.0 + dens_group_h + 10.0 + behavior_group_h;

    let clock_group_h = clock_group_height(m);
    let startup_group_h = (24.0
        + m.plain_font * 1.45
        + (m.plain_font + 14.0)
        + m.sub_font * 3.0
        + m.button_height
        + 54.0)
        .ceil();
    let startup_tab_h = clock_group_h + 12.0 + startup_group_h;

    outer_pad + tab_bar_h + tab_inner_pad + layout_tab_h.max(startup_tab_h) + feedback_h
}

fn compute_window_size(m: &ControlLookMetrics) -> (f32, f32) {
    let scale = (m.plain_font / 12.0).max(1.0);
    let w = (MIN_PREFS_WINDOW_WIDTH * scale).clamp(MIN_PREFS_WINDOW_WIDTH, 820.0).ceil();
    let h = (required_window_height(m, true) + 20.0)
        .max(MIN_PREFS_WINDOW_HEIGHT)
        .ceil();
    (w, h)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PositionCardColors {
    bg: u32,
    border: u32,
    fg: u32,
    icon_fg: u32,
}

fn position_card_colors(theme: &HaikuTheme, selected: bool) -> PositionCardColors {
    let bg = if selected {
        if theme.is_dark() {
            tint_color(theme.control_highlight, 1.48)
        } else {
            tint_color(theme.control_highlight, 0.16)
        }
    } else {
        theme.control_bg
    };
    let border = if selected {
        theme.control_highlight
    } else {
        tint_color(theme.panel_bg, B_DARKEN_2_TINT)
    };
    let fg = if selected && theme.is_dark() {
        0xFFFFFF
    } else {
        theme.control_text
    };
    let icon_fg = if selected {
        if theme.is_dark() {
            0xFFFFFF
        } else {
            theme.control_highlight
        }
    } else {
        theme.control_text
    };
    PositionCardColors {
        bg,
        border,
        fg,
        icon_fg,
    }
}

fn subtext_color(theme: &HaikuTheme) -> u32 {
    if theme.is_dark() {
        // Darken light panel_text slightly so secondary text stays subordinate
        // while preserving >= 4.5:1 WCAG AA contrast on dark panel_bg.
        tint_color(theme.panel_text, 1.28)
    } else {
        tint_color(theme.panel_text, 0.72)
    }
}

fn density_badge_color(theme: &HaikuTheme, colors: PositionCardColors, selected: bool) -> u32 {
    if theme.is_dark() {
        if selected {
            0xD6E4F5
        } else {
            tint_color(colors.fg, 1.24)
        }
    } else {
        tint_color(colors.fg, 0.72)
    }
}

fn feedback_banner_colors(theme: &HaikuTheme, is_error: bool) -> (u32, u32, u32) {
    if is_error {
        if theme.is_dark() {
            (ERROR_BG_DARK, ERROR_BORDER_RED, 0xFFD6D6)
        } else {
            (ERROR_BG_LIGHT, ERROR_BORDER_RED, ERROR_TEXT_LIGHT)
        }
    } else if theme.is_dark() {
        (theme.control_bg, theme.control_highlight, theme.control_text)
    } else {
        // Use panel_text in light mode so success banners exceed WCAG AA (>= 4.5:1)
        // under every AccentPreset including Amber (M-6).
        (
            tint_color(theme.control_highlight, 0.14),
            theme.control_highlight,
            theme.panel_text,
        )
    }
}
/// Persists `next` to `path` atomically and commits it to `current` ONLY when
/// the save succeeds, preventing silent in-memory/on-disk divergence.
fn commit_settings_change(
    current: &mut DeskbarSettings,
    next: DeskbarSettings,
    path: &Path,
) -> Result<(), String> {
    next.save(path)?;
    *current = next;
    Ok(())
}

#[derive(Debug, Clone)]
struct StatusFeedback {
    message: String,
    is_error: bool,
}

struct DeskbarPrefsView {
    catalog: Catalog,
    theme: HaikuTheme,
    force_appearance: Option<bool>,
    settings_path: PathBuf,
    pinned_path: PathBuf,
    launch_override_path: PathBuf,
    settings: DeskbarSettings,
    pinned_count: usize,
    boot_enabled: bool,
    runtime_status: DeskbarRuntimeStatus,
    sample_tray: TrayStatus,
    tabs: TabViewState,
    animate_ui: bool,
    status_feedback: Option<StatusFeedback>,
    focus_handle: FocusHandle,
}

impl DeskbarPrefsView {
    fn new(
        catalog: Catalog,
        theme: HaikuTheme,
        force_appearance: Option<bool>,
        initial_tab: usize,
        animate_ui: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_paths(
            catalog,
            theme,
            force_appearance,
            initial_tab,
            animate_ui,
            DeskbarSettings::default_path(),
            PinnedStore::default_path(),
            default_launch_override_path(),
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_with_paths(
        catalog: Catalog,
        theme: HaikuTheme,
        force_appearance: Option<bool>,
        initial_tab: usize,
        animate_ui: bool,
        settings_path: PathBuf,
        pinned_path: PathBuf,
        launch_override_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let ui_scale = prefs_ui_scale(&theme);
        window.set_rem_size(px(16.0 * ui_scale));

        cx.observe_window_appearance(window, |this, win, cx| {
            let sys = HaikuTheme::from_system();
            this.theme = resolve_prefs_theme(&sys, this.force_appearance);
            let next_scale = prefs_ui_scale(&this.theme);
            win.set_rem_size(px(16.0 * next_scale));
            cx.notify();
        })
        .detach();

        let settings = DeskbarSettings::load(&settings_path);
        let pinned_count = PinnedStore::load_or_default(&pinned_path).apps().len();
        let boot_enabled = is_boot_autostart_enabled(&launch_override_path);
        let runtime_status = bridge::deskbar_runtime_status();
        let mut sample_tray = TrayStatus::default();
        bridge::refresh_local_clock(&mut sample_tray);

        let mut tabs = TabViewState::new(vec![
            catalog.tr("Layout & Behavior").to_string(),
            catalog.tr("Clock & Startup").to_string(),
        ]);
        tabs.select(initial_tab);

        Self {
            catalog,
            theme,
            force_appearance,
            settings_path,
            pinned_path,
            launch_override_path,
            settings,
            pinned_count,
            boot_enabled,
            runtime_status,
            sample_tray,
            tabs,
            animate_ui,
            status_feedback: None,
            focus_handle: cx.focus_handle(),
        }
    }

    fn set_feedback(&mut self, key: &'static str, is_error: bool) {
        self.status_feedback = Some(StatusFeedback {
            message: self.catalog.tr(key).to_string(),
            is_error,
        });
    }

    fn refresh_live_state(&mut self) {
        self.pinned_count = PinnedStore::load_or_default(&self.pinned_path).apps().len();
        self.boot_enabled = is_boot_autostart_enabled(&self.launch_override_path);
        self.runtime_status = bridge::deskbar_runtime_status();
        bridge::refresh_local_clock(&mut self.sample_tray);
    }

    fn apply_settings(&mut self, next: DeskbarSettings, success_key: &'static str) {
        match commit_settings_change(&mut self.settings, next, &self.settings_path) {
            Ok(()) => {
                let _ = bridge::notify_settings_changed();
                self.set_feedback(success_key, false);
            }
            Err(err) => {
                eprintln!(
                    "[RenkuDeskbarPrefs] failed to save {}: {err}",
                    self.settings_path.display()
                );
                self.set_feedback("Could not save settings.", true);
            }
        }
    }

    fn toggle_boot_autostart(&mut self) {
        let next = !self.boot_enabled;
        match set_boot_autostart(&self.launch_override_path, next) {
            Ok(()) => {
                self.boot_enabled = is_boot_autostart_enabled(&self.launch_override_path);
                let key = if self.boot_enabled {
                    "Modern Deskbar enabled at boot."
                } else {
                    "Classic Deskbar restored for next boot."
                };
                self.set_feedback(key, false);
            }
            Err(err) => {
                eprintln!(
                    "[RenkuDeskbarPrefs] failed to update {}: {err}",
                    self.launch_override_path.display()
                );
                self.set_feedback("Could not update boot setting.", true);
            }
        }
    }

    fn reset_pinned_apps(&mut self) {
        let defaults = PinnedStore::default_renku_pins();
        match defaults.save(&self.pinned_path) {
            Ok(()) => {
                self.pinned_count = defaults.apps().len();
                let _ = bridge::notify_settings_changed();
                self.set_feedback("Pinned apps restored to defaults.", false);
            }
            Err(err) => {
                eprintln!(
                    "[RenkuDeskbarPrefs] failed to reset {}: {err}",
                    self.pinned_path.display()
                );
                self.set_feedback("Could not save settings.", true);
            }
        }
    }

    fn restore_defaults(&mut self) {
        self.apply_settings(DeskbarSettings::default(), "Defaults restored.");
    }

    fn switch_to_renku_now(&mut self, cx: &mut Context<Self>) {
        if bridge::switch_to_renku_deskbar() {
            self.set_feedback("Switching to Modern Deskbar…", false);
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(1200))
                    .await;
                let _ = this.update(cx, |view, cx| {
                    view.runtime_status = bridge::deskbar_runtime_status();
                    if view.runtime_status == DeskbarRuntimeStatus::RenkuDeskbarActive {
                        view.set_feedback("Switched to Modern Deskbar.", false);
                    } else {
                        view.set_feedback("Could not launch Modern Deskbar.", true);
                    }
                    cx.notify();
                });
            })
            .detach();
        } else {
            self.set_feedback("Could not launch Modern Deskbar.", true);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key.eq_ignore_ascii_case("escape") {
            cx.quit();
        }
    }

    fn render_position_card(
        &self,
        pos: DeskbarPosition,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let m = self.theme.metrics();
        let selected = self.settings.position == pos;
        let colors = position_card_colors(&self.theme, selected);
        let label = self.catalog.tr(pos.label_key()).to_string();

        let icon_px = (20.0 * prefs_ui_scale(&self.theme)).round().clamp(20.0, 32.0);
        let pos_id = pos.to_haiku_location() as usize;
        let card = div()
            .id(("prefs-pos-card", pos_id))
            .cursor_pointer()
            .flex_1()
            .h(px(position_card_height(&m)))
            .px(px(10.0))
            .rounded(px(3.0))
            .bg(rgb(colors.bg))
            .border_1()
            .border_color(rgb(colors.border))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _ev, _win, cx| {
                    let mut next = this.settings.clone();
                    next.position = pos;
                    this.apply_settings(next, "Settings saved.");
                    cx.notify();
                }),
            )
            .child(
                img(deskbar_icon_image(
                    DeskbarIcon::PositionGlyph(pos),
                    icon_px as u32,
                    colors.icon_fg,
                ))
                .w(px(icon_px))
                .h(px(icon_px))
                .flex_shrink_0(),
            )
            .child(
                div()
                    .text_size(px(m.plain_font))
                    .font_weight(if selected {
                        FontWeight::BOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(rgb(colors.fg))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(SharedString::from(label)),
            );
        if self.animate_ui {
            card.animated(
                ("prefs-pos-anim", pos_id),
                Motion::ease_out(ms(PREFS_CARD_FADE_MS)),
            )
            .bg(colors.bg)
            .border_color(colors.border)
            .into_any_element()
        } else {
            card.into_any_element()
        }
    }

    fn render_density_card(
        &self,
        density: DeskbarDensity,
        idx: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let m = self.theme.metrics();
        let selected = self.settings.density == density;
        let colors = position_card_colors(&self.theme, selected);
        let label = self.catalog.tr(density.label_key()).to_string();
        let px_badge = format!("{} px", density.metrics().bar_h as u32);
        let badge_fg = density_badge_color(&self.theme, colors, selected);

        let card = div()
            .id(("prefs-density-card", idx))
            .cursor_pointer()
            .flex_1()
            .h(px(density_card_height(&m)))
            .px(px(10.0))
            .rounded(px(3.0))
            .bg(rgb(colors.bg))
            .border_1()
            .border_color(rgb(colors.border))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _ev, _win, cx| {
                    let mut next = this.settings.clone();
                    next.density = density;
                    this.apply_settings(next, "Settings saved.");
                    cx.notify();
                }),
            )
            .child(
                div()
                    .text_size(px(m.plain_font))
                    .font_weight(if selected {
                        FontWeight::BOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(rgb(colors.fg))
                    .whitespace_nowrap()
                    .child(SharedString::from(label)),
            )
            .child(
                div()
                    .text_size(px(m.sub_font))
                    .text_color(rgb(badge_fg))
                    .whitespace_nowrap()
                    .child(SharedString::from(px_badge)),
            );
        if self.animate_ui {
            card.animated(
                ("prefs-density-anim", idx),
                Motion::ease_out(ms(PREFS_CARD_FADE_MS)),
            )
            .bg(colors.bg)
            .border_color(colors.border)
            .into_any_element()
        } else {
            card.into_any_element()
        }
    }

    fn render_layout_tab(&self, cx: &mut Context<Self>) -> gpui::Div {
        let m = self.theme.metrics();
        let subtext_col = subtext_color(&self.theme);

        let mut grid = div().w_full().flex().flex_col().gap(px(8.0));
        for row in POSITION_GRID_ROWS {
            let mut row_div = div().w_full().flex().flex_row().gap(px(8.0));
            for pos in row {
                row_div = row_div.child(self.render_position_card(pos, cx));
            }
            grid = grid.child(row_div);
        }

        let position_box = renku_group_frame(
            &self.theme,
            div()
                .w_full()
                .p(px(12.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(m.plain_font))
                        .text_color(rgb(self.theme.panel_text))
                        .child(self.catalog.tr("Screen Position").to_string()),
                )
                .child(grid),
        );

        let mut density_row = div().w_full().flex().flex_row().gap(px(8.0));
        for (idx, density) in DeskbarDensity::ALL.into_iter().enumerate() {
            density_row = density_row.child(self.render_density_card(density, idx, cx));
        }

        let density_box = renku_group_frame(
            &self.theme,
            div()
                .w_full()
                .p(px(12.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(m.plain_font))
                        .text_color(rgb(self.theme.panel_text))
                        .child(self.catalog.tr("Bar Size").to_string()),
                )
                .child(density_row),
        );

        let behavior_box = renku_group_frame(
            &self.theme,
            div()
                .w_full()
                .p(px(12.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(m.plain_font))
                        .text_color(rgb(self.theme.panel_text))
                        .child(self.catalog.tr("Behavior").to_string()),
                )
                .child(renku_checkbox(
                    &self.theme,
                    self.catalog.tr("Always on top"),
                    self.settings.always_on_top,
                    cx.listener(|this, _ev, _win, cx| {
                        let mut next = this.settings.clone();
                        next.always_on_top = !next.always_on_top;
                        this.apply_settings(next, "Settings saved.");
                        cx.notify();
                    }),
                ))
                .child(renku_checkbox(
                    &self.theme,
                    self.catalog.tr("Auto-hide Deskbar"),
                    self.settings.auto_hide,
                    cx.listener(|this, _ev, _win, cx| {
                        let mut next = this.settings.clone();
                        next.auto_hide = !next.auto_hide;
                        this.apply_settings(next, "Settings saved.");
                        cx.notify();
                    }),
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(renku_checkbox(
                            &self.theme,
                            self.catalog.tr("Auto-raise on screen edge"),
                            self.settings.auto_raise,
                            cx.listener(|this, _ev, _win, cx| {
                                let mut next = this.settings.clone();
                                next.auto_raise = !next.auto_raise;
                                this.apply_settings(next, "Settings saved.");
                                cx.notify();
                            }),
                        ))
                        .child(
                            div()
                                .pl(px(24.0))
                                .text_size(px(m.sub_font))
                                .text_color(rgb(subtext_col))
                                .child(
                                    self.catalog
                                        .tr("Raises Deskbar when pointer touches its edge while Always on top is off.")
                                        .to_string(),
                                ),
                        ),
                )
                .child(renku_checkbox(
                    &self.theme,
                    self.catalog.tr("Show live window previews on hover"),
                    self.settings.show_window_previews,
                    cx.listener(|this, _ev, _win, cx| {
                        let mut next = this.settings.clone();
                        next.show_window_previews = !next.show_window_previews;
                        this.apply_settings(next, "Settings saved.");
                        cx.notify();
                    }),
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(renku_checkbox(
                            &self.theme,
                            self.catalog.tr("Show full app list in vertical layout"),
                            self.settings.expanded,
                            cx.listener(|this, _ev, _win, cx| {
                                let mut next = this.settings.clone();
                                next.expanded = !next.expanded;
                                this.apply_settings(next, "Settings saved.");
                                cx.notify();
                            }),
                        ))
                        .child(
                            div()
                                .pl(px(24.0))
                                .text_size(px(m.sub_font))
                                .text_color(rgb(subtext_col))
                                .child(
                                    self.catalog
                                        .tr("Shows all pinned and running apps in Left or Right positions.")
                                        .to_string(),
                                ),
                        ),
                )
                .child(renku_separator(&self.theme))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .text_size(px(m.sub_font))
                                        .text_color(rgb(subtext_col))
                                        .child(format!(
                                            "{} {}",
                                            self.catalog.tr("Pinned apps:"),
                                            self.pinned_count
                                        )),
                                )
                                .child(renku_button(
                                    &self.theme,
                                    self.catalog.tr("Reset Pinned Apps"),
                                    ButtonStyle::Standard,
                                    cx.listener(|this, _ev, _win, cx| {
                                        this.reset_pinned_apps();
                                        cx.notify();
                                    }),
                                )),
                        )
                        .child(renku_button(
                            &self.theme,
                            self.catalog.tr("Restore Defaults"),
                            ButtonStyle::Standard,
                            cx.listener(|this, _ev, _win, cx| {
                                this.restore_defaults();
                                cx.notify();
                            }),
                        )),
                ),
        );

        let pos_box_h = position_group_height(&m);
        let dens_box_h = density_group_height(&m);
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(div().w_full().h(px(pos_box_h)).flex_shrink_0().child(position_box))
            .child(div().w_full().h(px(dens_box_h)).flex_shrink_0().child(density_box))
            .child(div().w_full().flex_1().child(behavior_box))
    }

    fn render_clock_and_startup_tab(&self, cx: &mut Context<Self>) -> gpui::Div {
        let m = self.theme.metrics();
        let subtext_col = subtext_color(&self.theme);
        let time_preview = format_clock_preview(&self.sample_tray, self.settings.show_seconds);
        let date_preview = self.catalog.format_short_date(
            self.sample_tray.weekday_sun0,
            self.sample_tray.day,
            self.sample_tray.month,
        );

        let scale = prefs_ui_scale(&self.theme);
        let mut clock_preview_chip = renku_box(&self.theme)
            .w(px((148.0 * scale).round()))
            .flex_shrink_0()
            .px(px(12.0))
            .py(px(8.0))
            .flex()
            .flex_col()
            .items_end()
            .justify_center()
            .gap(px(2.0))
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(m.plain_font + 2.0))
                    .text_color(rgb(self.theme.doc_text))
                    .whitespace_nowrap()
                    .child(time_preview),
            );
        if self.settings.show_date {
            clock_preview_chip = clock_preview_chip.child(
                div()
                    .text_size(px(m.sub_font))
                    .text_color(rgb(subtext_col))
                    .whitespace_nowrap()
                    .child(date_preview),
            );
        }

        let clock_box = renku_group_frame(
            &self.theme,
            div()
                .w_full()
                .p(px(12.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(m.plain_font))
                        .text_color(rgb(self.theme.panel_text))
                        .child(self.catalog.tr("Clock").to_string()),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(16.0))
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(10.0))
                                .child(renku_checkbox(
                                    &self.theme,
                                    self.catalog.tr("Show date in clock"),
                                    self.settings.show_date,
                                    cx.listener(|this, _ev, _win, cx| {
                                        let mut next = this.settings.clone();
                                        next.show_date = !next.show_date;
                                        this.apply_settings(next, "Settings saved.");
                                        cx.notify();
                                    }),
                                ))
                                .child(renku_checkbox(
                                    &self.theme,
                                    self.catalog.tr("Show seconds"),
                                    self.settings.show_seconds,
                                    cx.listener(|this, _ev, _win, cx| {
                                        let mut next = this.settings.clone();
                                        next.show_seconds = !next.show_seconds;
                                        this.apply_settings(next, "Settings saved.");
                                        cx.notify();
                                    }),
                                )),
                        )
                        .child(clock_preview_chip),
                ),
        );

        let (status_dot, status_label) = match self.runtime_status {
            DeskbarRuntimeStatus::RenkuDeskbarActive => (
                STATUS_ACTIVE_GREEN,
                self.catalog.tr("Active now: Modern Deskbar").to_string(),
            ),
            DeskbarRuntimeStatus::ClassicDeskbarActive => (
                STATUS_CLASSIC_AMBER,
                self.catalog.tr("Active now: Classic Deskbar").to_string(),
            ),
            DeskbarRuntimeStatus::NotRunning => (
                STATUS_OFFLINE_GRAY,
                self.catalog.tr("Active now: Not running").to_string(),
            ),
        };

        let dot_px = (9.0 * scale).round().clamp(9.0, 14.0);
        let mut runtime_row = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .w(px(dot_px))
                            .h(px(dot_px))
                            .rounded(px((dot_px * 0.5).ceil()))
                            .bg(rgb(status_dot))
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .text_size(px(m.plain_font))
                            .text_color(rgb(self.theme.panel_text))
                            .child(status_label),
                    ),
            );

        if self.runtime_status != DeskbarRuntimeStatus::RenkuDeskbarActive {
            runtime_row = runtime_row.child(renku_button(
                &self.theme,
                self.catalog.tr("Switch to Modern Deskbar"),
                ButtonStyle::Default,
                cx.listener(|this, _ev, _win, cx| {
                    this.switch_to_renku_now(cx);
                    cx.notify();
                }),
            ));
        }

        let startup_box = renku_group_frame(
            &self.theme,
            div()
                .w_full()
                .p(px(12.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(m.plain_font))
                        .text_color(rgb(self.theme.panel_text))
                        .child(self.catalog.tr("Startup").to_string()),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(renku_checkbox(
                            &self.theme,
                            self.catalog.tr("Start Modern Deskbar automatically at boot"),
                            self.boot_enabled,
                            cx.listener(|this, _ev, _win, cx| {
                                this.toggle_boot_autostart();
                                cx.notify();
                            }),
                        ))
                        .child(
                            div()
                                .pl(px(24.0))
                                .text_size(px(m.sub_font))
                                .text_color(rgb(subtext_col))
                                .child(
                                    self.catalog
                                        .tr("Replaces the classic Deskbar when RenkuOS boots. Uncheck and restart to revert.")
                                        .to_string(),
                                ),
                        ),
                )
                .child(renku_separator(&self.theme))
                .child(runtime_row),
        );

        let clock_box_h = clock_group_height(&m);
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(div().w_full().h(px(clock_box_h)).flex_shrink_0().child(clock_box))
            .child(div().w_full().flex_1().child(startup_box))
    }
}

impl Focusable for DeskbarPrefsView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DeskbarPrefsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        renku_kit::flush_evicted_kit_images(window, cx);
        if !self.focus_handle.is_focused(window) {
            window.focus(&self.focus_handle, cx);
        }

        let m = self.theme.metrics();
        let tab_content = if self.tabs.selected == 0 {
            self.render_layout_tab(cx)
        } else {
            self.render_clock_and_startup_tab(cx)
        };

        let entity = cx.entity().clone();
        let on_tab_select = move |idx: usize, _ev: &gpui::MouseDownEvent, _win: &mut Window, app: &mut gpui::App| {
            entity.update(app, |this, cx| {
                this.tabs.select(idx);
                this.refresh_live_state();
                cx.notify();
            });
        };
        let tab_view = if self.animate_ui {
            renku_tab_view_animated(
                "db-prefs-tabs",
                &self.theme,
                &self.tabs,
                on_tab_select,
                tab_content,
            )
        } else {
            renku_tab_view(&self.theme, &self.tabs, on_tab_select, tab_content)
        };

        let mut root = div()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .bg(rgb(self.theme.panel_bg))
            .p(px(m.window_spacing))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(tab_view);

        if let Some(feedback) = &self.status_feedback {
            let (banner_bg, banner_border, banner_fg) =
                feedback_banner_colors(&self.theme, feedback.is_error);
            let banner = div()
                .bg(rgb(banner_bg))
                .border_1()
                .border_color(rgb(banner_border))
                .rounded(px(2.0))
                .px(px(10.0))
                .py(px(5.0))
                .text_size(px(m.sub_font))
                .text_color(rgb(banner_fg))
                .child(feedback.message.clone());
            if self.animate_ui {
                root = root.child(banner.with_appear_transition(
                    "db-prefs-feedback",
                    Transition::move_edge(Edge::Bottom, 6.0).combined(Transition::opacity()),
                    Motion::ease_out(ms(DESKBAR_FEEDBACK_MS)),
                ));
            } else {
                root = root.child(banner);
            }
        }

        root
    }
}

fn main() -> std::process::ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    if should_print_help(&args) {
        print!("{}", prefs_help_text());
        return std::process::ExitCode::SUCCESS;
    }
    let mut headless_frames: Option<u32> = None;
    let mut locale_override: Option<String> = None;
    let mut appearance_override: Option<bool> = None;
    let mut initial_tab: usize = 0;
    let mut i = 1;
    while i < args.len() {
        match args[i].to_str() {
            Some("--headless-frames") if i + 1 < args.len() => {
                headless_frames = Some(
                    args[i + 1]
                        .to_str()
                        .map_or(10, parse_headless_frames),
                );
                i += 2;
            }
            Some("--locale") if i + 1 < args.len() => {
                if let Some(s) = args[i + 1].to_str() {
                    locale_override = Some(s.to_string());
                }
                i += 2;
            }
            Some("--appearance") if i + 1 < args.len() => {
                if let Some(s) = args[i + 1].to_str() {
                    appearance_override = match s.to_ascii_lowercase().as_str() {
                        "dark" => Some(true),
                        "light" => Some(false),
                        _ => None,
                    };
                }
                i += 2;
            }
            Some("--tab") if i + 1 < args.len() => {
                if let Some(s) = args[i + 1].to_str() {
                    initial_tab = parse_tab_arg(s);
                }
                i += 2;
            }
            _ => i += 1,
        }
    }

    let platform = if let Some(frames) = headless_frames {
        RenkuPlatform::new_headless_software(frames)
    } else {
        match RenkuPlatform::new_software(PREFS_SIGNATURE) {
            Ok(p) => p,
            Err(err) => {
                eprintln!("[RenkuDeskbarPrefs] failed to initialize RenkuPlatform: {err}");
                return std::process::ExitCode::FAILURE;
            }
        }
    };

    let catalog = match locale_override {
        Some(loc) => Catalog::for_locale(&loc),
        None => Catalog::from_system_locale(),
    };
    let system_theme = HaikuTheme::from_system();
    let theme = resolve_prefs_theme(&system_theme, appearance_override);
    let window_title = catalog.tr("Deskbar Preferences").to_string();

    let animate_ui = headless_frames.is_none();
    let (win_w, win_h) = compute_window_size(&theme.metrics());

    Application::with_platform(platform).run(move |cx| {
        let bounds = Bounds::centered(None, size(px(win_w), px(win_h)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(window_title.into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    DeskbarPrefsView::new(
                        catalog,
                        theme,
                        appearance_override,
                        initial_tab,
                        animate_ui,
                        window,
                        cx,
                    )
                })
            },
        )
        .detach();
    });
    std::process::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_grid_covers_all_six_native_positions_once() {
        let mut seen = Vec::new();
        for row in POSITION_GRID_ROWS {
            for pos in row {
                assert!(!seen.contains(&pos), "duplicate position {pos:?}");
                seen.push(pos);
            }
        }
        assert_eq!(seen.len(), DeskbarPosition::ALL.len());
        for pos in DeskbarPosition::ALL {
            assert!(seen.contains(&pos), "missing position {pos:?}");
        }
    }

    #[test]
    fn cli_parsers_and_clock_preview_format_cleanly() {
        assert_eq!(parse_tab_arg("0"), 0);
        assert_eq!(parse_tab_arg("layout"), 0);
        assert_eq!(parse_tab_arg("1"), 1);
        assert_eq!(parse_tab_arg("startup"), 1);
        assert_eq!(parse_tab_arg("clock"), 1);
        assert_eq!(parse_tab_arg("boot"), 1);

        assert_eq!(parse_headless_frames("0"), 1);
        assert_eq!(parse_headless_frames("25"), 25);
        assert_eq!(parse_headless_frames("999999"), MAX_HEADLESS_FRAMES);
        assert_eq!(parse_headless_frames("invalid"), 10);

        let tray = TrayStatus {
            hour: 9,
            minute: 5,
            second: 7,
            ..TrayStatus::default()
        };
        assert_eq!(format_clock_preview(&tray, false), "09:05");
        assert_eq!(format_clock_preview(&tray, true), "09:05:07");
    }

    #[test]
    fn position_card_colors_meet_wcag_contrast_in_light_and_dark() {
        for dark in [false, true] {
            let theme = if dark {
                HaikuTheme::dark()
            } else {
                HaikuTheme::light()
            };
            let sub_ratio =
                renku_kit::wcag_contrast_ratio(subtext_color(&theme), theme.panel_bg);
            assert!(
                sub_ratio >= 4.5,
                "subtext contrast {sub_ratio:.2} < 4.5 (dark={dark})"
            );
            for is_error in [false, true] {
                let (bg, _, fg) = feedback_banner_colors(&theme, is_error);
                let ratio = renku_kit::wcag_contrast_ratio(fg, bg);
                assert!(
                    ratio >= 4.5,
                    "banner contrast {ratio:.2} < 4.5 (dark={dark}, error={is_error})"
                );
            }
            for selected in [false, true] {
                let colors = position_card_colors(&theme, selected);
                let ratio = renku_kit::wcag_contrast_ratio(colors.fg, colors.bg);
                assert!(
                    ratio >= 4.5,
                    "card contrast {ratio:.2} < 4.5 (dark={dark}, selected={selected}, fg={:#06x}, bg={:#06x})",
                    colors.fg,
                    colors.bg
                );
                let badge = density_badge_color(&theme, colors, selected);
                let badge_ratio = renku_kit::wcag_contrast_ratio(badge, colors.bg);
                assert!(
                    badge_ratio >= 4.5,
                    "density badge contrast {badge_ratio:.2} < 4.5 (dark={dark}, selected={selected})"
                );
            }
        }
    }

    #[test]
    fn commit_settings_change_leaves_memory_unchanged_when_save_fails() {
        let dir = std::env::temp_dir().join(format!(
            "renku_deskbar_prefs_commit_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        #[cfg(unix)]
        {
            let victim = dir.join("victim.json");
            std::fs::write(&victim, "{}").unwrap();
            let link = dir.join("settings.json");
            std::os::unix::fs::symlink(&victim, &link).unwrap();

            let mut current = DeskbarSettings::default();
            let mut next = current.clone();
            next.position = DeskbarPosition::Top;
            assert!(commit_settings_change(&mut current, next, &link).is_err());
            assert_eq!(current.position, DeskbarPosition::Bottom);
        }

        let valid = dir.join("ok_settings.json");
        let mut current = DeskbarSettings::default();
        let mut next = current.clone();
        next.show_seconds = true;
        commit_settings_change(&mut current, next, &valid).expect("valid save commits");
        assert!(current.show_seconds);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn window_height_accommodates_both_tabs_with_feedback_banner() {
        for font_size in [12.0_f32, 14.0, 15.0, 18.0] {
            let mut theme = HaikuTheme::light();
            theme.plain_font_size = font_size;
            let m = theme.metrics();
            let (win_w, win_h) = compute_window_size(&m);
            let needed = required_window_height(&m, true);
            assert!(win_w >= MIN_PREFS_WINDOW_WIDTH);
            assert!(
                needed <= win_h,
                "prefs window height {win_h} < required {needed} at font={font_size}"
            );
        }
    }

    #[test]
    fn prefs_headless_interactions_persist_settings_pins_autostart_and_esc_quits() {
        use gpui::{Keystroke, Modifiers, MouseDownEvent, PlatformInput, Point};
        use renku_deskbar::pinned::PinnedApp;
        use std::cell::Cell;
        use std::rc::Rc;

        let dir = std::env::temp_dir().join(format!(
            "renku_deskbar_prefs_headless_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let settings_path = dir.join("settings.json");
        let pinned_path = dir.join("pinned.json");
        let launch_override_path = dir.join("launch_override");

        DeskbarSettings::default().save(&settings_path).unwrap();
        let mut custom_pins = PinnedStore::default();
        custom_pins.pin(PinnedApp {
            signature: "application/x-vnd.Haiku-Terminal".into(),
            path: "/boot/system/apps/Terminal".into(),
            display_name: "Terminal".into(),
        });
        custom_pins.save(&pinned_path).unwrap();

        let mouse_down = |x: f32, y: f32| {
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: Point::new(px(x), px(y)),
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            })
        };
        let key_down = |key: &str| {
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke {
                    modifiers: Modifiers::default(),
                    key: key.to_string(),
                    key_char: None,
                },
                is_held: false,
                prefer_character_input: false,
            })
        };

        let platform = RenkuPlatform::new_headless_software(2);
        let theme = HaikuTheme::light();
        let m = theme.metrics();
        let (win_w, win_h) = compute_window_size(&m);
        let passed = Rc::new(Cell::new(false));
        let passed_run = passed.clone();
        let sp = settings_path.clone();
        let pp = pinned_path.clone();
        let lp = launch_override_path.clone();

        Application::with_platform(platform).run(move |cx| {
            let bounds = Bounds::centered(None, size(px(win_w), px(win_h)), cx);
            let sp_win = sp.clone();
            let pp_win = pp.clone();
            let lp_win = lp.clone();
            let open_task = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: None,
                    ..Default::default()
                },
                move |window, cx| {
                    cx.new(|cx| {
                        DeskbarPrefsView::new_with_paths(
                            Catalog::for_locale("en"),
                            theme,
                            Some(false),
                            0,
                            false,
                            sp_win,
                            pp_win,
                            lp_win,
                            window,
                            cx,
                        )
                    })
                },
            );

            let passed_task = passed_run.clone();
            cx.spawn(async move |cx| {
                let handle = open_task.await.unwrap();
                let any_win: gpui::AnyWindowHandle = handle.into();
                let draw = |cx: &mut gpui::AsyncApp| {
                    let _ = cx.update_window(any_win, |_, window, cx| {
                        let _ = window.draw(cx);
                    });
                };
                let dispatch = |cx: &mut gpui::AsyncApp, ev: PlatformInput| {
                    let _ = cx.update_window(any_win, |_, window, cx| {
                        window.dispatch_event(ev, cx);
                    });
                };

                draw(cx);

                let pos_box_h = position_group_height(&m);
                let dens_box_h = density_group_height(&m);
                let tab_bar_h = (m.plain_font + 14.0).ceil();
                let content_top = m.window_spacing + tab_bar_h + m.window_spacing;

                // 1. Click Position cards: Top (row 0, col 1) and RightTop (row 0, col 2)
                let pos_row0_y = content_top + 12.0 + m.plain_font * 1.4 + 10.0 + position_card_height(&m) * 0.5;
                dispatch(cx, mouse_down(win_w * 0.5, pos_row0_y));
                let _ = handle.update(cx, |v, _, _| {
                    assert_eq!(v.settings.position, DeskbarPosition::Top);
                    assert_eq!(DeskbarSettings::load(&sp).position, DeskbarPosition::Top);
                    let fb = v.status_feedback.as_ref().expect("feedback banner shown");
                    assert!(!fb.is_error);
                    assert_eq!(fb.message, "Settings saved.");
                });
                draw(cx);

                dispatch(cx, mouse_down(win_w * 0.80, pos_row0_y));
                let _ = handle.update(cx, |v, _, _| {
                    assert_eq!(v.settings.position, DeskbarPosition::RightTop);
                    assert_eq!(DeskbarSettings::load(&sp).position, DeskbarPosition::RightTop);
                });
                draw(cx);

                // 2. Click Density cards: Compact (col 0) and Large (col 2)
                let dens_top = content_top + pos_box_h + 10.0;
                let dens_y = dens_top + 12.0 + m.plain_font * 1.4 + 10.0 + density_card_height(&m) * 0.5;
                dispatch(cx, mouse_down(win_w * 0.20, dens_y));
                let _ = handle.update(cx, |v, _, _| {
                    assert_eq!(v.settings.density, DeskbarDensity::Compact);
                    assert_eq!(DeskbarSettings::load(&sp).density, DeskbarDensity::Compact);
                });
                draw(cx);

                dispatch(cx, mouse_down(win_w * 0.80, dens_y));
                let _ = handle.update(cx, |v, _, _| {
                    assert_eq!(v.settings.density, DeskbarDensity::Large);
                    assert_eq!(DeskbarSettings::load(&sp).density, DeskbarDensity::Large);
                });
                draw(cx);

                // 3. Behavior checkboxes: scan vertically from behavior box header through all 5 checkboxes
                let beh_top = dens_top + dens_box_h + 10.0;
                let mut clicked_aot = false;
                let mut clicked_ah = false;
                let mut clicked_ar = false;
                let mut clicked_prev = false;
                let mut clicked_exp = false;
                let initial_settings = handle.update(cx, |v, _, _| v.settings.clone()).unwrap();
                let mut y = beh_top + 38.0;
                while y < beh_top + 225.0 {
                    let before = handle.update(cx, |v, _, _| v.settings.clone()).unwrap();
                    dispatch(cx, mouse_down(80.0, y));
                    let after = handle.update(cx, |v, _, _| v.settings.clone()).unwrap();
                    if after.always_on_top != before.always_on_top {
                        clicked_aot = true;
                        y += 26.0;
                    } else if after.auto_hide != before.auto_hide {
                        clicked_ah = true;
                        y += 26.0;
                    } else if after.auto_raise != before.auto_raise {
                        clicked_ar = true;
                        y += 40.0;
                    } else if after.show_window_previews != before.show_window_previews {
                        clicked_prev = true;
                        y += 26.0;
                    } else if after.expanded != before.expanded {
                        clicked_exp = true;
                        break;
                    } else {
                        y += 8.0;
                    }
                    draw(cx);
                }
                assert!(clicked_aot, "Always on top checkbox must toggle on click");
                assert!(clicked_ah, "Auto-hide checkbox must toggle on click");
                assert!(clicked_ar, "Auto-raise checkbox must toggle on click");
                assert!(clicked_prev, "Window previews checkbox must toggle on click");
                assert!(clicked_exp, "Expand vertical rail checkbox must toggle on click");
                let persisted = DeskbarSettings::load(&sp);
                assert_ne!(persisted.always_on_top, initial_settings.always_on_top);
                assert_ne!(persisted.auto_hide, initial_settings.auto_hide);
                assert_ne!(persisted.auto_raise, initial_settings.auto_raise);
                assert_ne!(persisted.show_window_previews, initial_settings.show_window_previews);
                assert_ne!(persisted.expanded, initial_settings.expanded);

                // 4. Click "Reset Pinned Apps" and "Restore Defaults" buttons at bottom of Behavior box
                let expected_default_pins = PinnedStore::default_renku_pins().apps().len();
                let mut reset_pins_ok = false;
                let mut restore_defaults_ok = false;
                let mut btn_y = y + 36.0;
                while btn_y < win_h - 40.0 {
                    if !reset_pins_ok {
                        dispatch(cx, mouse_down(185.0, btn_y));
                        draw(cx);
                        let _ = handle.update(cx, |v, _, _| {
                            if v.pinned_count == expected_default_pins
                                && v.status_feedback
                                    .as_ref()
                                    .is_some_and(|f| !f.is_error && f.message == "Pinned apps restored to defaults.")
                            {
                                reset_pins_ok = true;
                            }
                        });
                    }
                    if reset_pins_ok && !restore_defaults_ok {
                        dispatch(cx, mouse_down(win_w - 85.0, btn_y));
                        draw(cx);
                        let _ = handle.update(cx, |v, _, _| {
                            if v.settings == DeskbarSettings::default()
                                && v.status_feedback
                                    .as_ref()
                                    .is_some_and(|f| !f.is_error && f.message == "Defaults restored.")
                            {
                                restore_defaults_ok = true;
                            }
                        });
                        if restore_defaults_ok {
                            break;
                        }
                    }
                    btn_y += 10.0;
                }
                assert!(reset_pins_ok, "Reset Pinned Apps button must restore defaults and show feedback");
                assert_eq!(PinnedStore::load_or_default(&pp).apps().len(), expected_default_pins);
                assert!(restore_defaults_ok, "Restore Defaults button must restore DeskbarSettings::default()");
                assert_eq!(DeskbarSettings::load(&sp), DeskbarSettings::default());

                // 5. Switch to Tab 1 ("Clock & Startup")
                let tab_y = m.window_spacing + tab_bar_h * 0.5;
                dispatch(cx, mouse_down(180.0, tab_y));
                let _ = handle.update(cx, |v, _, _| {
                    assert_eq!(v.tabs.selected, 1, "clicking Clock & Startup tab must select tab 1");
                });
                draw(cx);

                // 6. Toggle Clock checkboxes ("Show date in clock" and "Show seconds")
                let mut toggled_date = false;
                let mut toggled_secs = false;
                let mut cy = content_top + 36.0;
                while cy < content_top + clock_group_height(&m) {
                    let before = handle.update(cx, |v, _, _| v.settings.clone()).unwrap();
                    dispatch(cx, mouse_down(80.0, cy));
                    let after = handle.update(cx, |v, _, _| v.settings.clone()).unwrap();
                    if after.show_date != before.show_date {
                        toggled_date = true;
                        cy += 26.0;
                    } else if after.show_seconds != before.show_seconds {
                        toggled_secs = true;
                        break;
                    } else {
                        cy += 8.0;
                    }
                    draw(cx);
                }
                assert!(toggled_date, "Show date in clock checkbox must toggle & persist");
                assert!(toggled_secs, "Show seconds checkbox must toggle & persist");
                let disk_clock = DeskbarSettings::load(&sp);
                assert!(!disk_clock.show_date);
                assert!(disk_clock.show_seconds);

                // 7. Toggle Boot autostart checkbox on then off
                let startup_top = content_top + clock_group_height(&m) + 12.0;
                let mut boot_y = startup_top + 36.0;
                let mut boot_toggled_on = false;
                while boot_y < startup_top + 96.0 {
                    dispatch(cx, mouse_down(80.0, boot_y));
                    draw(cx);
                    let enabled = handle.update(cx, |v, _, _| v.boot_enabled).unwrap();
                    if enabled {
                        boot_toggled_on = true;
                        break;
                    }
                    boot_y += 8.0;
                }
                assert!(boot_toggled_on, "Boot autostart checkbox must enable launch_override");
                assert!(is_boot_autostart_enabled(&lp));
                let _ = handle.update(cx, |v, _, _| {
                    let fb = v.status_feedback.as_ref().expect("boot enabled feedback");
                    assert!(!fb.is_error);
                    assert_eq!(fb.message, "Modern Deskbar enabled at boot.");
                });

                dispatch(cx, mouse_down(80.0, boot_y));
                draw(cx);
                let _ = handle.update(cx, |v, _, _| {
                    assert!(!v.boot_enabled);
                    let fb = v.status_feedback.as_ref().expect("boot disabled feedback");
                    assert!(!fb.is_error);
                    assert_eq!(fb.message, "Classic Deskbar restored for next boot.");
                });
                assert!(!is_boot_autostart_enabled(&lp));

                // 8. Escape key quits RenkuDeskbarPrefs cleanly
                passed_task.set(true);
                dispatch(cx, key_down("escape"));
            })
            .detach();
        });

        let _ = std::fs::remove_dir_all(&dir);
        assert!(passed.get(), "RenkuDeskbarPrefs headless interaction test did not complete");
    }

    #[test]
    fn appearance_override_preserves_hidpi_font_size_and_system_metrics() {
        let mut sys = HaikuTheme::light();
        sys.plain_font_size = 18.0;
        sys.bold_font_size = 18.0;
        sys.fixed_font_size = 16.0;
        sys.menu_font_size = 18.0;
        sys.double_arrows = true;
        sys.knob_style = 2;
        sys.min_knob_size = 20;

        let dark = resolve_prefs_theme(&sys, Some(true));
        assert!(dark.is_dark());
        assert_eq!(dark.plain_font_size, 18.0);
        assert_eq!(dark.bold_font_size, 18.0);
        assert_eq!(dark.fixed_font_size, 16.0);
        assert_eq!(dark.menu_font_size, 18.0);
        assert!(dark.double_arrows);
        assert_eq!(dark.knob_style, 2);
        assert_eq!(dark.min_knob_size, 20);
        assert_eq!(prefs_ui_scale(&dark), 1.5);

        let light = resolve_prefs_theme(&sys, Some(false));
        assert!(!light.is_dark());
        assert_eq!(light.plain_font_size, 18.0);
        assert_eq!(prefs_ui_scale(&light), 1.5);

        let inherited = resolve_prefs_theme(&sys, None);
        assert_eq!(inherited.plain_font_size, 18.0);
    }

    #[test]
    fn prefs_help_flag_and_localized_window_title() {
        assert!(should_print_help(&[
            OsString::from("RenkuDeskbar"),
            OsString::from("-h")
        ]));
        assert!(should_print_help(&[
            OsString::from("RenkuDeskbar"),
            OsString::from("--help")
        ]));
        assert!(!should_print_help(&[
            OsString::from("RenkuDeskbar"),
            OsString::from("--tab"),
            OsString::from("0")
        ]));
        let text = prefs_help_text();
        assert!(text.contains("--appearance"));
        assert!(text.contains("--locale"));
        assert!(text.contains("--tab"));
        assert!(text.contains("--headless-frames"));

        assert_eq!(
            Catalog::for_locale("en").tr("Deskbar Preferences"),
            "Deskbar Preferences"
        );
        assert_eq!(
            Catalog::for_locale("fr").tr("Deskbar Preferences"),
            "Préférences de Deskbar"
        );
        assert_eq!(
            Catalog::for_locale("ja").tr("Deskbar Preferences"),
            "Deskbar 設定"
        );
    }
}
