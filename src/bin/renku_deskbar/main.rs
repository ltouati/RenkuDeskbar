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
//!   Notification Center, and native Haiku BShelf replicant tray

#![forbid(unsafe_code)]

mod bar_view;
#[cfg(test)]
mod interaction_tests;
mod model;
mod popover_view;
mod types;

use crate::bar_view::DeskbarView;
use crate::model::DeskbarModel;
use crate::popover_view::PopoverView;
use crate::types::{
    BoundedIconCache, LaunchMode, MAX_APP_ICON_CACHE, PopoverMode, deskbar_bar_flags,
    deskbar_popover_flags, parse_open_menu_arg, resolve_launch_mode,
};
use gpui::{
    App, AppContext, Application, Bounds, Entity, WindowBounds, WindowKind, WindowOptions, point,
    px, size,
};
use gpui_renku::RenkuPlatform;
use renku_deskbar::bridge::{self, TrayStatus};
use renku_deskbar::deskbar_anim::LaunchBounceTracker;
use renku_deskbar::edge_visibility::EdgeVisibilityController;
use renku_deskbar::i18n::Catalog;
use renku_deskbar::instance::{
    AcquireError, acquire_instance, pid_file_path, validate_lock_path,
};
use renku_deskbar::live_preview::LivePreviewWorker;
use renku_deskbar::menu::{MenuFolderNav, MenuSection};
use renku_deskbar::pinned::{PinnedStore, merge_pinned_and_running};
use renku_deskbar::position::{
    DeskbarPosition, DeskbarSettings, ScreenRect, compute_bar_rect_with_density,
};
use renku_deskbar::preview::{
    HoverPreviewController, PREVIEW_CAPTURE_H, PREVIEW_CAPTURE_W, PreviewAnchor,
};
use renku_deskbar::replicants::{HORIZONTAL_TRAY_HEIGHT, ReplicantTrayMetrics};
use std::process::ExitCode;
use std::time::Instant;

fn parse_finite_progress(raw: &str) -> Option<f32> {
    raw.parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.0, 1.0))
}

fn should_print_help(args: &[String]) -> bool {
    args.iter().skip(1).any(|a| a == "-h" || a == "--help")
}

fn deskbar_help_text() -> &'static str {
    concat!(
        "Usage: Deskbar [OPTIONS]\n",
        "\n",
        "Options:\n",
        "  -h, --help                         Show this help message and exit\n",
        "  --preview                          Run in preview mode alongside an existing Deskbar\n",
        "  --replace                          Stop the existing system Deskbar and claim system Deskbar\n",
        "  --position <POS>                   Override position (bottom|top|left-top|right-top|left-bottom|right-bottom)\n",
        "  --appearance <dark|light>          Override light or dark appearance\n",
        "  --locale <en|fr|de|es|ja>          Override UI language\n",
        "  --open-preview <APP|any>           Open live window preview popover on startup\n",
        "  --open-menu[=<SECTION>]            Open app menu (applications|recent|preferences|position|folder:<path>)\n",
        "  --menu-slide-progress <0.0..1.0>   Freeze folder slide transition progress\n",
        "  --send-team-icon <ID> <NAME|--clear> [--target-sig <SIG>]\n",
        "                                     Send a custom team icon IPC message\n",
    )
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if should_print_help(&args) {
        print!("{}", deskbar_help_text());
        return ExitCode::SUCCESS;
    }
    if let Some(pos) = args.iter().position(|a| a == "--send-team-icon") {
        let target_sig = args
            .iter()
            .position(|a| a == "--target-sig")
            .and_then(|i| args.get(i + 1))
            .map(String::as_str)
            .unwrap_or("application/x-vnd.Be-TSKB");
        let Some(team_id) = args.get(pos + 1).and_then(|s| s.parse::<i32>().ok()) else {
            eprintln!("Usage: Deskbar --send-team-icon <team_id> <name|--clear> [--target-sig <sig>]");
            return ExitCode::FAILURE;
        };
        let arg2 = args.get(pos + 2).map(String::as_str).unwrap_or("--clear");
        let res = if arg2 == "--clear" {
            bridge::send_team_icon_ipc(target_sig, team_id, None, None, true)
        } else {
            // 16x16 vivid orange-red BGRA32 test badge icon for 'stti' E2E verification
            let mut bgra = vec![0u8; 16 * 16 * 4];
            for px in bgra.as_chunks_mut::<4>().0 {
                px[0] = 0x10; // B
                px[1] = 0x6B; // G
                px[2] = 0xFF; // R
                px[3] = 0xFF; // A
            }
            bridge::send_team_icon_ipc(
                target_sig,
                team_id,
                Some(arg2),
                Some((16, 16, &bgra)),
                false,
            )
        };
        return match res {
            Ok(()) => ExitCode::SUCCESS,
            Err(rc) => {
                eprintln!("[RenkuDeskbar] --send-team-icon failed: rc={rc}");
                ExitCode::FAILURE
            }
        };
    }

    let replace_flag = args.iter().any(|a| a == "--replace");
    let preview_flag = args.iter().any(|a| a == "--preview");
    let mode = resolve_launch_mode(
        replace_flag,
        preview_flag,
        bridge::is_legacy_deskbar_running(),
    );
    // Validate the target lock path (0700 dir, O_NOFOLLOW regular file) BEFORE
    // stopping a live Deskbar so a symlink/permission failure never leaves the
    // desktop without a Deskbar (DB-M2).
    if mode == LaunchMode::ReplaceExisting {
        let target_lock = pid_file_path(false);
        if let Err(err) = validate_lock_path(&target_lock) {
            eprintln!("[RenkuDeskbar] refusing to replace existing Deskbar: {err}");
            return ExitCode::FAILURE;
        }
        if !bridge::stop_existing_deskbar() {
            eprintln!(
                "[RenkuDeskbar] warning: existing application/x-vnd.Be-TSKB did not stop in time; falling back to --preview"
            );
        }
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
        .and_then(|s| parse_finite_progress(s));

    let _guard = match acquire_instance(pid_file_path(preview_mode)) {
        Ok(g) => g,
        Err(AcquireError::AlreadyRunning(path)) => {
            eprintln!(
                "[RenkuDeskbar] already running ({}); exiting cleanly.",
                path.display()
            );
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            eprintln!("[RenkuDeskbar] refusing to start: {err}");
            return ExitCode::FAILURE;
        }
    };

    let signature = if preview_mode {
        "application/x-vnd.RenkuOS-Deskbar"
    } else {
        "application/x-vnd.Be-TSKB"
    };
    let platform = match RenkuPlatform::new_software(signature) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("[RenkuDeskbar] failed to initialize RenkuPlatform: {err}");
            return ExitCode::FAILURE;
        }
    };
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
        let (workspace_current, workspace_count) = bridge::query_workspaces();
        let bar_rect = compute_bar_rect_with_density(
            screen.bounds,
            settings.position,
            settings.density,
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
        bridge::install_deskbar_ipc(
            settings.position,
            settings.expanded,
            settings.always_on_top,
            settings.auto_raise,
            settings.auto_hide,
        );

        let bar_flags = deskbar_bar_flags(settings.always_on_top);
        let pop_flags = deskbar_popover_flags();

        // Single GPUI-owned DeskbarModel created cleanly BEFORE either window opens
        let model: Entity<DeskbarModel> = cx.new(|_| DeskbarModel {
            platform: platform_for_run.clone(),
            bar_handle: None,
            popover_handle: None,
            settings,
            settings_path,
            pinned_store,
            pinned_path,
            pinned_slots,
            running_apps,
            screen,
            base_bar_rect: bar_rect,
            bar_rect,
            edge_ctrl: EdgeVisibilityController::new(),
            popover_rect: None,
            popover_opened_at: Instant::now(),
            popover_focusable: false,
            last_mouse_buttons: 0,
            tray,
            workspace_current,
            workspace_count,
            replicants: ReplicantTrayMetrics::default(),
            last_tray_config: None,
            force_dark,
            catalog,
            icon_cache: BoundedIconCache::new(MAX_APP_ICON_CACHE),
            preview_session: bridge::PreviewCaptureSession::new(
                PREVIEW_CAPTURE_W,
                PREVIEW_CAPTURE_H,
            ),
            live_preview: LivePreviewWorker::spawn(PREVIEW_CAPTURE_W, PREVIEW_CAPTURE_H),
            preview_generation: 0,
            last_preview_refresh: Instant::now(),
            stale_bar_images: Vec::new(),
            stale_preview_images: Vec::new(),
            menu_apps: Vec::new(),
            menu_prefs: Vec::new(),
            menu_recent: Vec::new(),
            menu_font_size: renku_kit::HaikuTheme::from_system().plain_font_size,
            menu_search: String::new(),
            menu_selected_idx: 0,
            menu_keyboard_active: false,
            menu_nav: MenuFolderNav::default(),
            menu_slide: None,
            hover_ctrl: HoverPreviewController::new(),
            manual_preview_lock: false,
            popover: PopoverMode::Hidden,
            pin_drag: None,
            launch_bounces: LaunchBounceTracker::new(),
            vert_running_scroll: 0,
            overflow_scroll: 0,
            drop_targets: Vec::new(),
            last_tick: Instant::now(),
            last_clock_refresh: Instant::now(),
            last_apps_refresh: Instant::now(),
        });

        // Synchronously join live-preview capture thread, destroy persistent
        // preview BBitmaps, release app_server preview cache, unregister IPC
        // filter, and join watcher looper while BApplication is still alive.
        let model_for_quit = model.clone();
        cx.on_app_quit(move |cx| {
            model_for_quit.update(cx, |m, _| {
                m.live_preview.shutdown();
                m.preview_session.close();
            });
            bridge::keep_window_previews(false);
            bridge::uninstall_deskbar_ipc();
            bridge::stop_watcher();
            async {}
        })
        .detach();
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
            // Open Window 0 (Deskbar Bar)
            let model_for_bar = model.clone();
            let bar_task = cx.update(|cx| {
                platform_for_run.open_window_with_flags(
                    bar_flags,
                    bar_opts,
                    cx,
                    move |window, cx| {
                        let bar_any = window.window_handle();
                        model_for_bar.update(cx, |m, _| m.bar_handle = Some(bar_any));
                        cx.new(|cx| DeskbarView::new(model_for_bar.clone(), window, cx))
                    },
                )
            });
            let bar_handle = match bar_task.await {
                Ok(h) => h,
                Err(err) => {
                    eprintln!("[RenkuDeskbar] failed to open Deskbar bar window: {err}");
                    cx.update(|cx| cx.quit());
                    return;
                }
            };
            platform_for_run.set_window_title(bar_handle.into(), "Deskbar");

            // Initialize native Haiku BShelf replicant tray inside Window 0
            cx.update(|cx| {
                let st = model.read(cx);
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
                if !bridge::init_replicant_tray(
                    0.0,
                    0.0,
                    init_w,
                    init_h,
                    p.bar_bg,
                    p.text,
                    vertical,
                    !preview_mode,
                ) {
                    #[cfg(target_os = "haiku")]
                    eprintln!("[RenkuDeskbar] warning: native replicant tray init returned false");
                }
            });

            // Open Window 1 (Reusable Floating Popover — hidden immediately before Frame 1)
            let model_for_pop = model.clone();
            let platform_for_pop = platform_for_run.clone();
            let pop_task = cx.update(|cx| {
                platform_for_run.open_window_with_flags(
                    pop_flags,
                    pop_opts,
                    cx,
                    move |window, cx| {
                        let pop_any = window.window_handle();
                        platform_for_pop.set_window_visible(pop_any, false);
                        model_for_pop.update(cx, |m, _| m.popover_handle = Some(pop_any));
                        cx.new(|cx| PopoverView::new(model_for_pop.clone(), cx))
                    },
                )
            });
            let pop_handle = match pop_task.await {
                Ok(h) => h,
                Err(err) => {
                    eprintln!("[RenkuDeskbar] failed to open Deskbar popover window: {err}");
                    cx.update(|cx| cx.quit());
                    return;
                }
            };
            platform_for_run.set_window_title(pop_handle.into(), "DeskbarPopover");
            let _ = bridge::init_popover_handle();

            // Optional deterministic audit/preview startup hooks (`--open-preview` / `--open-menu`)
            cx.update(|cx| {
                if let Some(target_name) = open_preview_app {
                    model.update(cx, |st, cx| {
                        let target_lower = target_name.to_ascii_lowercase();
                        let dm = st.settings.density.metrics();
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
                                    ScreenRect::new(
                                        199.0 + (idx as f32) * (dm.pin_tile_w + 4.0),
                                        3.0,
                                        dm.pin_tile_w,
                                        dm.pin_tile_h,
                                    )
                                } else {
                                    ScreenRect::new(
                                        8.0,
                                        108.0 + ((idx / 4) as f32) * (dm.pin_tile_h + 6.0),
                                        dm.vert_w - 16.0,
                                        dm.pin_tile_h + 2.0,
                                    )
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
                                                + (pin_count as f32) * (dm.pin_tile_w + 4.0)
                                                + 13.0
                                                + (idx as f32) * (dm.pill_max_w + 4.0),
                                            5.0,
                                            dm.pill_max_w,
                                            dm.pill_h,
                                        )
                                    } else {
                                        ScreenRect::new(
                                            6.0,
                                            190.0 + (idx as f32) * (dm.pill_h + 3.0),
                                            dm.vert_w - 12.0,
                                            dm.pill_h,
                                        )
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
                    });
                } else if let Some((start_section, folder_path)) = open_menu_start {
                    model.update(cx, |st, cx| {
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
                        cx.notify();
                    });
                }
            });
        })
        .detach();
    });

    // Idempotent fallback cleanup if on_app_quit did not trigger (e.g., abnormal exit)
    bridge::uninstall_deskbar_ipc();
    bridge::stop_watcher();
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ShellApp, bgra_to_render_image};
    use gpui_renku::WindowFlags;

    #[test]
    fn deskbar_and_popover_enable_native_compositor_shadows() {
        let on_top = deskbar_bar_flags(true);
        assert!(on_top.uses_bordered_shadow_look());
        assert_ne!(on_top.0 & WindowFlags::DESKBAR.0, 0);
        assert_ne!(on_top.0 & WindowFlags::FLOATING.0, 0);

        let normal = deskbar_bar_flags(false);
        assert!(normal.uses_bordered_shadow_look());
        assert_ne!(normal.0 & WindowFlags::DESKBAR.0, 0);
        assert_eq!(normal.0 & WindowFlags::FLOATING.0, 0);

        let pop = deskbar_popover_flags();
        assert!(pop.uses_bordered_shadow_look());
        assert_ne!(pop.0 & WindowFlags::FLOATING.0, 0);
        assert_ne!(pop.0 & WindowFlags::ALL_WORKSPACES.0, 0);
        assert_ne!(pop.0 & WindowFlags::AVOID_FOCUS.0, 0);
    }

    #[test]
    fn shell_apps_match_installed_renku_binary_names_and_signatures() {
        assert_eq!(ShellApp::Spotlight.binary_name(), "Spotlight");
        assert_eq!(
            ShellApp::Spotlight.signature(),
            "application/x-vnd.RenkuOS-Spotlight"
        );
        assert_eq!(ShellApp::MissionControl.binary_name(), "MissionControl");
        assert_eq!(
            ShellApp::MissionControl.signature(),
            "application/x-vnd.RenkuOS-MissionControl"
        );
        assert_eq!(ShellApp::ControlCenter.binary_name(), "ControlCenter");
        assert_eq!(
            ShellApp::NotificationCenter.binary_name(),
            "NotificationCenter"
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
            Some((MenuSection::Applications, Vec::new()))
        );
        assert_eq!(
            parse_open_menu_arg("--open-menu=preferences"),
            Some((MenuSection::Preferences, Vec::new()))
        );
        assert_eq!(
            parse_open_menu_arg("--open-menu=position"),
            Some((MenuSection::Position, Vec::new()))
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
        assert_eq!(parse_open_menu_arg("--unknown"), None);
    }

    #[test]
    fn bounded_icon_cache_enforces_cap_memoizes_misses_and_returns_evicted_image() {
        let mut cache = BoundedIconCache::new(2);
        let mk = || bgra_to_render_image(1, 1, vec![255, 255, 255, 255]).unwrap();
        assert!(cache.insert(String::new(), Some(mk())).is_none());
        assert_eq!(cache.len(), 0);
        // Negative lookup (`None`) is memoized so missing icons never storm FFI (DB-H1)
        assert!(cache.insert("no-icon".into(), None).is_none());
        assert_eq!(cache.get("no-icon"), Some(None));
        assert!(cache.insert("app-a".into(), Some(mk())).is_none());
        assert_eq!(cache.len(), 2);
        // Evicting a negative-cache entry returns None (no GPU image to drop)
        assert!(cache.insert("app-b".into(), Some(mk())).is_none());
        assert!(cache.get("no-icon").is_none());
        assert_eq!(cache.len(), 2);
        // Evicting a positive-cache entry ("app-a") returns its RenderImage for GPU drop
        assert!(cache.insert("app-c".into(), Some(mk())).is_some());
        assert_eq!(cache.len(), 2);
        assert!(cache.get("app-a").is_none());
        assert!(matches!(cache.get("app-b"), Some(Some(_))));
        assert!(matches!(cache.get("app-c"), Some(Some(_))));
    }

    #[test]
    fn menu_slide_progress_parser_rejects_non_finite_values() {
        assert_eq!(parse_finite_progress("0.5"), Some(0.5));
        assert_eq!(parse_finite_progress("2.0"), Some(1.0));
        assert_eq!(parse_finite_progress("NaN"), None);
        assert_eq!(parse_finite_progress("inf"), None);
    }

    #[test]
    fn palette_pin_badge_meets_wcag_aa_in_light_and_dark() {
        for dark in [false, true] {
            let p = crate::types::Palette::for_mode(dark);
            let ratio = renku_kit::wcag_contrast_ratio(p.pin_badge_fg, p.popover_bg);
            assert!(
                ratio >= 4.5,
                "pin_badge_fg contrast {ratio:.2} < 4.5 (dark={dark})"
            );
        }
    }

    #[test]
    fn help_flag_parsing_and_usage_text() {
        assert!(should_print_help(&["Deskbar".into(), "-h".into()]));
        assert!(should_print_help(&["Deskbar".into(), "--help".into()]));
        assert!(should_print_help(&[
            "Deskbar".into(),
            "--preview".into(),
            "--help".into()
        ]));
        assert!(!should_print_help(&["Deskbar".into(), "--preview".into()]));
        let text = deskbar_help_text();
        assert!(text.contains("--preview"));
        assert!(text.contains("--position"));
        assert!(text.contains("--appearance"));
        assert!(text.contains("--locale"));
    }

    #[test]
    fn idle_tick_interval_halves_idle_wakeups_when_seconds_hidden() {
        use crate::model::idle_tick_interval_ms;
        assert_eq!(idle_tick_interval_ms(true, false, false, false, false), 16);
        assert_eq!(idle_tick_interval_ms(false, true, false, false, false), 33);
        assert_eq!(idle_tick_interval_ms(false, false, true, false, false), 40);
        assert_eq!(idle_tick_interval_ms(false, false, false, true, false), 120);
        assert_eq!(idle_tick_interval_ms(false, false, false, false, true), 250);
        assert_eq!(idle_tick_interval_ms(false, false, false, false, false), 500);
    }
}
