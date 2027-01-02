// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Headless GPUI interaction tests for `DeskbarView` and `PopoverView`,
//! exercising real mouse/keyboard dispatch via `RenkuPlatform::new_headless_software`.

use crate::bar_view::DeskbarView;
use crate::model::DeskbarModel;
use crate::popover_view::PopoverView;
use crate::types::{
    BoundedIconCache, ContextMenuTarget, MAX_APP_ICON_CACHE, PinDragState, PopoverMode,
    PreviewContent, PreviewWindowCard,
};
use gpui::{
    AppContext, Application, Bounds, Entity, KeyDownEvent, Keystroke, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, Point, ScrollDelta, ScrollEvent,
    ScrollSource, TouchPhase, WindowBounds, WindowOptions, point, px, size,
};
use gpui_renku::RenkuPlatform;
use renku_deskbar::bridge::{self, ScreenInfo, TeamWindowInfo, TrayStatus};
use renku_deskbar::deskbar_anim::LaunchBounceTracker;
use renku_deskbar::edge_visibility::EdgeVisibilityController;
use renku_deskbar::i18n::Catalog;
use renku_deskbar::live_preview::LivePreviewWorker;
use renku_deskbar::menu::{MenuAppEntry, MenuFolderNav, MenuSection};
use renku_deskbar::pinned::{
    PinnedApp, PinnedStore, RunningAppEntry, merge_pinned_and_running,
};
use renku_deskbar::position::{
    DeskbarPosition, DeskbarSettings, ScreenRect, compute_bar_rect_with_density,
};
use renku_deskbar::preview::{HoverPreviewController, PreviewAnchor};
use renku_deskbar::replicants::ReplicantTrayMetrics;
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

fn fresh_temp_dir(label: &str) -> PathBuf {
    let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "renku_deskbar_ui_{label}_{}_{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn mouse_down(button: MouseButton, x: f32, y: f32) -> PlatformInput {
    PlatformInput::MouseDown(MouseDownEvent {
        button,
        position: Point::new(px(x), px(y)),
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    })
}

fn mouse_move(pressed: Option<MouseButton>, x: f32, y: f32) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent {
        position: Point::new(px(x), px(y)),
        pressed_button: pressed,
        modifiers: Modifiers::default(),
    })
}

fn mouse_up(button: MouseButton, x: f32, y: f32) -> PlatformInput {
    PlatformInput::MouseUp(MouseUpEvent {
        button,
        position: Point::new(px(x), px(y)),
        modifiers: Modifiers::default(),
        click_count: 1,
    })
}

fn key_down(key: &str) -> PlatformInput {
    PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke {
            modifiers: Modifiers::default(),
            key: key.to_string(),
            key_char: None,
        },
        is_held: false,
        prefer_character_input: false,
    })
}

fn key_char(ch: &str) -> PlatformInput {
    PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke {
            modifiers: Modifiers::default(),
            key: ch.to_string(),
            key_char: Some(ch.to_string()),
        },
        is_held: false,
        prefer_character_input: true,
    })
}

fn sample_pins() -> Vec<PinnedApp> {
    vec![
        PinnedApp {
            signature: "application/x-vnd.Haiku-Terminal".into(),
            path: "/boot/system/apps/Terminal".into(),
            display_name: "Terminal".into(),
        },
        PinnedApp {
            signature: "application/x-vnd.Haiku-StyledEdit".into(),
            path: "/boot/system/apps/StyledEdit".into(),
            display_name: "StyledEdit".into(),
        },
        PinnedApp {
            signature: "application/x-vnd.Haiku-WebPositive".into(),
            path: "/boot/system/apps/WebPositive".into(),
            display_name: "WebPositive".into(),
        },
    ]
}

fn build_test_model(
    platform: Rc<RenkuPlatform>,
    dir: &std::path::Path,
    settings: DeskbarSettings,
    pins: Vec<PinnedApp>,
    cx: &mut gpui::App,
) -> Entity<DeskbarModel> {
    let settings_path = dir.join("settings.json");
    let pinned_path = dir.join("pinned.json");
    settings.save(&settings_path).unwrap();
    let mut pinned_store = PinnedStore::default();
    for p in pins {
        pinned_store.pin(p);
    }
    pinned_store.save(&pinned_path).unwrap();

    let screen = ScreenInfo {
        bounds: ScreenRect::new(0.0, 0.0, 1280.0, 800.0),
        desktop_bg_rgb: 0x336698,
    };
    let (pinned_slots, running_apps) = merge_pinned_and_running(&pinned_store, &[]);
    let bar_rect = compute_bar_rect_with_density(
        screen.bounds,
        settings.position,
        settings.density,
        settings.expanded,
        pinned_slots.len(),
        running_apps.len(),
        0.0,
    );

    cx.new(|_| DeskbarModel {
        platform,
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
        tray: TrayStatus {
            hour: 14,
            minute: 30,
            second: 15,
            day: 29,
            month: 12,
            weekday_sun0: 2,
            ..Default::default()
        },
        workspace_current: 0,
        workspace_count: 4,
        replicants: ReplicantTrayMetrics::default(),
        last_tray_config: None,
        force_dark: Some(false),
        catalog: Catalog::for_locale("en"),
        icon_cache: BoundedIconCache::new(MAX_APP_ICON_CACHE),
        preview_session: bridge::PreviewCaptureSession::new(64, 48),
        live_preview: LivePreviewWorker::spawn(64, 48),
        preview_generation: 0,
        last_preview_refresh: Instant::now(),
        stale_bar_images: Vec::new(),
        stale_preview_images: Vec::new(),
        menu_apps: Vec::new(),
        menu_prefs: Vec::new(),
        menu_recent: Vec::new(),
        menu_font_size: 12.0,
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
    })
}

fn rect_center(r: ScreenRect) -> (f32, f32) {
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

#[test]
fn deskbar_horizontal_pin_drag_reorders_and_mouse_up_out_cleans_up() {
    let dir = fresh_temp_dir("horiz_drag");
    let platform = RenkuPlatform::new_headless_software(2);
    let platform_run = platform.clone();
    let passed = Rc::new(Cell::new(false));
    let passed_run = passed.clone();
    let dir_run = dir.clone();

    Application::with_platform(platform).run(move |cx| {
        let settings = DeskbarSettings {
            position: DeskbarPosition::Bottom,
            auto_hide: true,
            ..Default::default()
        };
        let model = build_test_model(platform_run, &dir_run, settings, sample_pins(), cx);
        let bar_rect = model.read(cx).bar_rect;
        let model_win = model.clone();

        let open_task = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(bar_rect.w), px(bar_rect.h)),
                ))),
                titlebar: None,
                ..Default::default()
            },
            move |window, cx| {
                let any = window.window_handle();
                model_win.update(cx, |m, _| m.bar_handle = Some(any));
                cx.new(|cx| DeskbarView::new(model_win.clone(), window, cx))
            },
        );

        let passed_task = passed_run.clone();
        let pinned_path = dir_run.join("pinned.json");
        cx.spawn(async move |cx| {
            let bar_handle = open_task.await.unwrap();
            let bar_any: gpui::AnyWindowHandle = bar_handle.into();
            let draw = |cx: &mut gpui::AsyncApp| {
                let _ = cx.update_window(bar_any, |_, window, cx| {
                    let _ = window.draw(cx);
                });
            };
            let dispatch = |cx: &mut gpui::AsyncApp, ev: PlatformInput| {
                let _ = cx.update_window(bar_any, |_, window, cx| {
                    window.dispatch_event(ev, cx);
                });
            };

            draw(cx);

            let (p0, p1, p2) = cx.update(|cx| {
                let st = model.read(cx);
                assert!(st.drop_targets.len() >= 3);
                (
                    rect_center(st.drop_targets[0].rect_local),
                    rect_center(st.drop_targets[1].rect_local),
                    rect_center(st.drop_targets[2].rect_local),
                )
            });

            // 1. Press on pin 0, release OUTSIDE bar -> on_mouse_up_out must clear pin_drag!
            dispatch(cx, mouse_down(MouseButton::Left, p0.0, p0.1));
            cx.update(|cx| {
                assert!(
                    model.read(cx).pin_drag.is_some(),
                    "pin_drag must start on left mouse down"
                );
            });
            dispatch(cx, mouse_move(Some(MouseButton::Left), p0.0, -25.0));
            dispatch(cx, mouse_up(MouseButton::Left, p0.0, -25.0));
            cx.update(|cx| {
                assert!(
                    model.read(cx).pin_drag.is_none(),
                    "pin_drag must be cleared when mouse is released outside bar (Bug 1)"
                );
            });
            draw(cx);

            // 2. Horizontal drag-to-reorder: drag pin 0 across pin 1 onto pin 2 and release
            dispatch(cx, mouse_down(MouseButton::Left, p0.0, p0.1));
            dispatch(cx, mouse_move(Some(MouseButton::Left), p1.0, p1.1));
            draw(cx);
            dispatch(cx, mouse_move(Some(MouseButton::Left), p2.0, p2.1));
            draw(cx);
            dispatch(cx, mouse_up(MouseButton::Left, p2.0, p2.1));
            cx.update(|cx| {
                let st = model.read(cx);
                assert!(st.pin_drag.is_none());
                let names: Vec<&str> = st
                    .pinned_store
                    .apps()
                    .iter()
                    .map(|a| a.display_name.as_str())
                    .collect();
                assert_eq!(names, vec!["StyledEdit", "WebPositive", "Terminal"]);
                let reloaded = PinnedStore::load_or_default(&pinned_path);
                let disk_names: Vec<&str> = reloaded
                    .apps()
                    .iter()
                    .map(|a| a.display_name.as_str())
                    .collect();
                assert_eq!(disk_names, vec!["StyledEdit", "WebPositive", "Terminal"]);
            });

            // 3. tick() watchdog: if OS screen_mouse reports buttons == 0, clear stuck pin_drag
            cx.update(|cx| {
                model.update(cx, |st, cx| {
                    st.pin_drag = Some(PinDragState {
                        start_x: p0.0,
                        start_y: p0.1,
                        active: true,
                        over_idx: 1,
                        path: "/boot/system/apps/Terminal".into(),
                        signature: "application/x-vnd.Haiku-Terminal".into(),
                        display_name: "Terminal".into(),
                        team_ids: Vec::new(),
                        anchor_local: ScreenRect::new(p0.0, p0.1, 36.0, 36.0),
                    });
                    assert!(!st.reconcile_pin_drag_with_mouse_buttons(Some((p0.0, p0.1, 1)), cx));
                    assert!(st.pin_drag.is_some());
                    assert!(st.reconcile_pin_drag_with_mouse_buttons(Some((p0.0, p0.1, 0)), cx));
                    assert!(st.pin_drag.is_none());
                });
            });

            // 4. Pressing Escape while DeskbarView has focus also dismisses an open popover
            cx.update(|cx| {
                model.update(cx, |st, cx| {
                    st.popover = PopoverMode::ClockContext;
                    cx.notify();
                });
            });
            let _ = bar_handle.update(cx, |view, window, cx| {
                let fh = view.focus_handle_for_test();
                window.focus(&fh, cx);
            });
            draw(cx);
            dispatch(cx, key_down("escape"));
            cx.update(|cx| {
                assert!(
                    matches!(model.read(cx).popover, PopoverMode::Hidden),
                    "Escape on DeskbarView must dismiss an open popover (Bug 4)"
                );
            });

            cx.update(|cx| {
                model.update(cx, |m, _| {
                    m.live_preview.shutdown();
                    m.preview_session.close();
                });
                passed_task.set(true);
                cx.quit();
            });
        })
        .detach();
    });

    let _ = std::fs::remove_dir_all(&dir);
    assert!(passed.get(), "horizontal pin drag headless test did not complete");
}

#[test]
fn deskbar_vertical_pin_drag_reorders_clicks_and_mouse_up_out_cleans_up() {
    let dir = fresh_temp_dir("vert_drag");
    let platform = RenkuPlatform::new_headless_software(2);
    let platform_run = platform.clone();
    let passed = Rc::new(Cell::new(false));
    let passed_run = passed.clone();
    let dir_run = dir.clone();

    Application::with_platform(platform).run(move |cx| {
        let settings = DeskbarSettings {
            position: DeskbarPosition::RightTop,
            expanded: true,
            ..Default::default()
        };
        let model = build_test_model(platform_run, &dir_run, settings, sample_pins(), cx);
        let bar_rect = model.read(cx).bar_rect;
        let model_win = model.clone();

        let open_task = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(bar_rect.w), px(bar_rect.h)),
                ))),
                titlebar: None,
                ..Default::default()
            },
            move |window, cx| {
                let any = window.window_handle();
                model_win.update(cx, |m, _| m.bar_handle = Some(any));
                cx.new(|cx| DeskbarView::new(model_win.clone(), window, cx))
            },
        );

        let passed_task = passed_run.clone();
        let pinned_path = dir_run.join("pinned.json");
        cx.spawn(async move |cx| {
            let bar_handle = open_task.await.unwrap();
            let bar_any: gpui::AnyWindowHandle = bar_handle.into();
            let draw = |cx: &mut gpui::AsyncApp| {
                let _ = cx.update_window(bar_any, |_, window, cx| {
                    let _ = window.draw(cx);
                });
            };
            let dispatch = |cx: &mut gpui::AsyncApp, ev: PlatformInput| {
                let _ = cx.update_window(bar_any, |_, window, cx| {
                    window.dispatch_event(ev, cx);
                });
            };

            draw(cx);

            let (p0, p1, p2) = cx.update(|cx| {
                let st = model.read(cx);
                assert!(st.drop_targets.len() >= 3);
                (
                    rect_center(st.drop_targets[0].rect_local),
                    rect_center(st.drop_targets[1].rect_local),
                    rect_center(st.drop_targets[2].rect_local),
                )
            });

            // 1. Vertical drag-to-reorder: drag pin 0 across pin 1 onto pin 2 (>= 10px)
            dispatch(cx, mouse_down(MouseButton::Left, p0.0, p0.1));
            dispatch(cx, mouse_move(Some(MouseButton::Left), p1.0, p1.1));
            draw(cx);
            dispatch(cx, mouse_move(Some(MouseButton::Left), p2.0, p2.1));
            draw(cx);
            dispatch(cx, mouse_up(MouseButton::Left, p2.0, p2.1));
            cx.update(|cx| {
                let st = model.read(cx);
                assert!(st.pin_drag.is_none());
                let names: Vec<&str> = st
                    .pinned_store
                    .apps()
                    .iter()
                    .map(|a| a.display_name.as_str())
                    .collect();
                assert_eq!(
                    names,
                    vec!["StyledEdit", "WebPositive", "Terminal"],
                    "vertical Deskbar drag-to-reorder must reorder PinnedStore (Bug 2)"
                );
                let reloaded = PinnedStore::load_or_default(&pinned_path);
                let disk_names: Vec<&str> = reloaded
                    .apps()
                    .iter()
                    .map(|a| a.display_name.as_str())
                    .collect();
                assert_eq!(disk_names, vec!["StyledEdit", "WebPositive", "Terminal"]);
            });
            draw(cx);

            // 2. Vertical on_mouse_up_out cleans up pin_drag without triggering launch
            dispatch(cx, mouse_down(MouseButton::Left, p0.0, p0.1));
            cx.update(|cx| {
                assert!(model.read(cx).pin_drag.is_some());
            });
            dispatch(cx, mouse_up(MouseButton::Left, -25.0, p0.1));
            cx.update(|cx| {
                assert!(
                    model.read(cx).pin_drag.is_none(),
                    "vertical on_mouse_up_out must clear pin_drag (Bug 1/2)"
                );
            });
            draw(cx);

            // 3. Click < 10px invokes handle_app_click (triggers launch bounce for non-running pin)
            dispatch(cx, mouse_down(MouseButton::Left, p0.0, p0.1));
            dispatch(cx, mouse_move(Some(MouseButton::Left), p0.0 + 3.0, p0.1 + 2.0));
            dispatch(cx, mouse_up(MouseButton::Left, p0.0 + 3.0, p0.1 + 2.0));
            cx.update(|cx| {
                let st = model.read(cx);
                assert!(st.pin_drag.is_none());
                let names: Vec<&str> = st
                    .pinned_store
                    .apps()
                    .iter()
                    .map(|a| a.display_name.as_str())
                    .collect();
                assert_eq!(names, vec!["StyledEdit", "WebPositive", "Terminal"]);
                assert!(
                    st.launch_bounces.generation_for(
                        "application/x-vnd.Haiku-StyledEdit",
                        "/boot/system/apps/StyledEdit",
                    ) > 0,
                    "short click (< 10px) in vertical mode must invoke handle_app_click"
                );
            });

            cx.update(|cx| {
                model.update(cx, |m, _| {
                    m.live_preview.shutdown();
                    m.preview_session.close();
                });
                passed_task.set(true);
                cx.quit();
            });
        })
        .detach();
    });

    let _ = std::fs::remove_dir_all(&dir);
    assert!(passed.get(), "vertical pin drag headless test did not complete");
}

#[test]
fn popover_renku_menu_keyboard_search_folders_pin_and_position_preserves_expanded() {
    let dir = fresh_temp_dir("popover_menu");
    let platform = RenkuPlatform::new_headless_software(2);
    let platform_run = platform.clone();
    let passed = Rc::new(Cell::new(false));
    let passed_run = passed.clone();
    let dir_run = dir.clone();

    Application::with_platform(platform).run(move |cx| {
        let settings = DeskbarSettings {
            position: DeskbarPosition::Bottom,
            expanded: false,
            ..Default::default()
        };
        let initial_pins = vec![PinnedApp {
            signature: "application/x-vnd.Haiku-Terminal".into(),
            path: "/boot/system/apps/Terminal".into(),
            display_name: "Terminal".into(),
        }];
        let model = build_test_model(platform_run, &dir_run, settings, initial_pins, cx);
        model.update(cx, |st, _| {
            st.menu_apps = vec![
                MenuAppEntry {
                    name: "Tools".into(),
                    path: "/boot/system/apps/Tools".into(),
                    is_preference: false,
                    is_folder: true,
                    children: vec![
                        MenuAppEntry {
                            name: "Calculator".into(),
                            path: "/boot/system/apps/Calculator".into(),
                            is_preference: false,
                            is_folder: false,
                            children: Vec::new(),
                        },
                        MenuAppEntry {
                            name: "DeskCalc".into(),
                            path: "/boot/system/apps/DeskCalc".into(),
                            is_preference: false,
                            is_folder: false,
                            children: Vec::new(),
                        },
                    ],
                },
                MenuAppEntry {
                    name: "StyledEdit".into(),
                    path: "/boot/system/apps/StyledEdit".into(),
                    is_preference: false,
                    is_folder: false,
                    children: Vec::new(),
                },
                MenuAppEntry {
                    name: "WebPositive".into(),
                    path: "/boot/system/apps/WebPositive".into(),
                    is_preference: false,
                    is_folder: false,
                    children: Vec::new(),
                },
            ];
        });

        let (pop_w, pop_h) = model.read(cx).menu_metrics().renku_menu_size(1280.0, 800.0);
        let model_win = model.clone();
        let open_task = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(pop_w), px(pop_h)),
                ))),
                titlebar: None,
                ..Default::default()
            },
            move |window, cx| {
                let any = window.window_handle();
                model_win.update(cx, |m, _| {
                    m.popover_handle = Some(any);
                    m.popover = PopoverMode::RenkuMenu {
                        section: MenuSection::Applications,
                        anchor_local: ScreenRect::new(8.0, 4.0, 104.0, 36.0),
                    };
                });
                cx.new(|cx| PopoverView::new(model_win.clone(), cx))
            },
        );

        let passed_task = passed_run.clone();
        let settings_path = dir_run.join("settings.json");
        let pinned_path = dir_run.join("pinned.json");
        cx.spawn(async move |cx| {
            let pop_handle = open_task.await.unwrap();
            let pop_any: gpui::AnyWindowHandle = pop_handle.into();
            let draw = |cx: &mut gpui::AsyncApp| {
                let _ = cx.update_window(pop_any, |_, window, cx| {
                    let _ = window.draw(cx);
                });
            };
            let dispatch = |cx: &mut gpui::AsyncApp, ev: PlatformInput| {
                let _ = cx.update_window(pop_any, |_, window, cx| {
                    window.dispatch_event(ev, cx);
                });
            };

            draw(cx);

            // 1. Bug 5: unfocused row-0 must NOT be activated blindly on Enter or Right
            dispatch(cx, key_down("enter"));
            cx.update(|cx| {
                let st = model.read(cx);
                assert!(
                    matches!(st.popover, PopoverMode::RenkuMenu { .. }),
                    "Enter before keyboard selection must keep RenkuMenu open (Bug 5)"
                );
                assert!(
                    st.menu_nav.is_at_root(),
                    "Enter before keyboard selection must not drill into unhighlighted row 0 (Bug 5)"
                );
            });
            dispatch(cx, key_down("right"));
            cx.update(|cx| {
                let st = model.read(cx);
                assert!(
                    st.menu_nav.is_at_root(),
                    "Right before keyboard selection must not drill into unhighlighted row 0 (Bug 5)"
                );
            });

            // 2. Down activates highlight at row 0 ("Tools"), Right drills in, Left/Backspace goes back
            dispatch(cx, key_down("down"));
            cx.update(|cx| {
                let st = model.read(cx);
                assert!(st.menu_keyboard_active);
                assert_eq!(st.menu_selected_idx, 0);
            });
            dispatch(cx, key_down("right"));
            cx.update(|cx| {
                assert_eq!(model.read(cx).menu_nav.current_folder(), Some("Tools"));
            });
            draw(cx);
            dispatch(cx, key_down("left"));
            cx.update(|cx| {
                assert!(model.read(cx).menu_nav.is_at_root());
            });
            draw(cx);
            dispatch(cx, key_down("right"));
            cx.update(|cx| {
                assert_eq!(model.read(cx).menu_nav.current_folder(), Some("Tools"));
            });
            draw(cx);
            dispatch(cx, key_down("backspace"));
            cx.update(|cx| {
                assert!(model.read(cx).menu_nav.is_at_root());
            });
            draw(cx);

            // 3. Search query -> Down/Up -> Escape clears search first -> re-type -> Enter launches & hides
            dispatch(cx, key_char("c"));
            dispatch(cx, key_char("a"));
            dispatch(cx, key_char("l"));
            cx.update(|cx| {
                let st = model.read(cx);
                assert_eq!(st.menu_search, "cal");
                assert!(st.menu_keyboard_active);
                assert_eq!(st.menu_selected_idx, 0);
            });
            draw(cx);
            dispatch(cx, key_down("down"));
            cx.update(|cx| {
                assert_eq!(model.read(cx).menu_selected_idx, 1);
            });
            dispatch(cx, key_down("up"));
            cx.update(|cx| {
                assert_eq!(model.read(cx).menu_selected_idx, 0);
            });
            // First Escape clears search without hiding popover
            dispatch(cx, key_down("escape"));
            cx.update(|cx| {
                let st = model.read(cx);
                assert!(st.menu_search.is_empty());
                assert!(matches!(st.popover, PopoverMode::RenkuMenu { .. }));
            });
            // Second Escape hides RenkuMenu
            dispatch(cx, key_down("escape"));
            cx.update(|cx| {
                assert!(matches!(model.read(cx).popover, PopoverMode::Hidden));
            });

            // Re-open, type search query, press Enter -> launches & dismisses
            cx.update(|cx| {
                model.update(cx, |st, cx| {
                    st.popover = PopoverMode::RenkuMenu {
                        section: MenuSection::Applications,
                        anchor_local: ScreenRect::new(8.0, 4.0, 104.0, 36.0),
                    };
                    cx.notify();
                });
            });
            draw(cx);
            dispatch(cx, key_char("s"));
            dispatch(cx, key_char("t"));
            dispatch(cx, key_char("y"));
            dispatch(cx, key_down("enter"));
            cx.update(|cx| {
                assert!(matches!(model.read(cx).popover, PopoverMode::Hidden));
            });

            // 4. Pin / Unpin button inside RenkuMenu mutates PinnedStore & persists
            cx.update(|cx| {
                model.update(cx, |st, cx| {
                    st.popover = PopoverMode::RenkuMenu {
                        section: MenuSection::Applications,
                        anchor_local: ScreenRect::new(8.0, 4.0, 104.0, 36.0),
                    };
                    cx.notify();
                });
            });
            draw(cx);
            // Row 1 ("StyledEdit") Pin badge is near the right edge of row 1:
            // Top padding (10) + tab_h (26) + body py (6) + search_h (28) + gap (5) + row 0 (30) + gap (2) + half row 1 (15) = ~122
            let mm = cx.update(|cx| model.read(cx).menu_metrics());
            let row1_y = 10.0 + mm.tab_h + 6.0 + mm.search_h + 5.0 + mm.row_h + 2.0 + mm.row_h * 0.5;
            let pin_x = pop_w - 28.0;
            dispatch(cx, mouse_down(MouseButton::Left, pin_x, row1_y));
            cx.update(|cx| {
                assert!(
                    model
                        .read(cx)
                        .pinned_store
                        .is_pinned("", "/boot/system/apps/StyledEdit"),
                    "clicking Pin in RenkuMenu must pin StyledEdit"
                );
                let disk = PinnedStore::load_or_default(&pinned_path);
                assert!(disk.is_pinned("", "/boot/system/apps/StyledEdit"));
            });
            draw(cx);
            // Click Unpin badge at same spot
            dispatch(cx, mouse_down(MouseButton::Left, pin_x, row1_y));
            cx.update(|cx| {
                assert!(
                    !model
                        .read(cx)
                        .pinned_store
                        .is_pinned("", "/boot/system/apps/StyledEdit"),
                    "clicking Unpin in RenkuMenu must unpin StyledEdit"
                );
            });

            // 5. Bug 3: Position tab clicks must preserve settings.expanded = false
            cx.update(|cx| {
                model.update(cx, |st, cx| {
                    st.settings.expanded = false;
                    st.settings.position = DeskbarPosition::Bottom;
                    st.popover = PopoverMode::RenkuMenu {
                        section: MenuSection::Position,
                        anchor_local: ScreenRect::new(8.0, 4.0, 104.0, 36.0),
                    };
                    cx.notify();
                });
            });
            draw(cx);
            // Position card 1 (Top, second card in 2-col grid): top pad (10) + tab_h (26) + body py (6) + half card_h
            let card_y = 10.0 + mm.tab_h + 6.0 + mm.pos_card_h * 0.5;
            let card_right_x = pop_w * 0.72;
            dispatch(cx, mouse_down(MouseButton::Left, card_right_x, card_y));
            cx.update(|cx| {
                let st = model.read(cx);
                assert_ne!(
                    st.settings.position,
                    DeskbarPosition::Bottom,
                    "clicking Position card must update position"
                );
                assert!(
                    !st.settings.expanded,
                    "clicking Position card in RenkuMenu must preserve expanded = false (Bug 3)"
                );
                let reloaded = DeskbarSettings::load(&settings_path);
                assert_eq!(reloaded.position, st.settings.position);
                assert!(
                    !reloaded.expanded,
                    "persisted settings.json must preserve expanded = false (Bug 3)"
                );
            });

            cx.update(|cx| {
                model.update(cx, |m, _| {
                    m.live_preview.shutdown();
                    m.preview_session.close();
                });
                passed_task.set(true);
                cx.quit();
            });
        })
        .detach();
    });

    let _ = std::fs::remove_dir_all(&dir);
    assert!(passed.get(), "popover RenkuMenu headless test did not complete");
}

#[test]
fn popover_escape_dismisses_all_modes_and_app_context_pin_mutates_store() {
    let dir = fresh_temp_dir("popover_escape");
    let platform = RenkuPlatform::new_headless_software(2);
    let platform_run = platform.clone();
    let passed = Rc::new(Cell::new(false));
    let passed_run = passed.clone();
    let dir_run = dir.clone();

    Application::with_platform(platform).run(move |cx| {
        let model = build_test_model(
            platform_run,
            &dir_run,
            DeskbarSettings::default(),
            sample_pins(),
            cx,
        );
        let model_pop = model.clone();
        let pop_task = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(320.0), px(260.0)),
                ))),
                titlebar: None,
                ..Default::default()
            },
            move |window, cx| {
                let any = window.window_handle();
                model_pop.update(cx, |m, _| m.popover_handle = Some(any));
                cx.new(|cx| PopoverView::new(model_pop.clone(), cx))
            },
        );

        let passed_task = passed_run.clone();
        cx.spawn(async move |cx| {
            let pop_handle = pop_task.await.unwrap();
            let pop_any: gpui::AnyWindowHandle = pop_handle.into();
            let draw = |cx: &mut gpui::AsyncApp| {
                let _ = cx.update_window(pop_any, |_, window, cx| {
                    let _ = window.draw(cx);
                });
            };
            let dispatch = |cx: &mut gpui::AsyncApp, ev: PlatformInput| {
                let _ = cx.update_window(pop_any, |_, window, cx| {
                    window.dispatch_event(ev, cx);
                });
            };

            let anchor = ScreenRect::new(200.0, 4.0, 36.0, 36.0);

            // 1. Escape dismisses AppContext (Bug 4)
            cx.update(|cx| {
                model.update(cx, |st, cx| {
                    st.open_context_menu(
                        ContextMenuTarget {
                            signature: "application/x-vnd.Haiku-Terminal".into(),
                            path: "/boot/system/apps/Terminal".into(),
                            name: "Terminal".into(),
                            is_pinned: true,
                            pinned_index: Some(0),
                            pinned_total: 3,
                            running: false,
                            team_ids: Vec::new(),
                            anchor_local: anchor,
                        },
                        cx,
                    );
                });
            });
            draw(cx);
            dispatch(cx, key_down("escape"));
            cx.update(|cx| {
                assert!(
                    matches!(model.read(cx).popover, PopoverMode::Hidden),
                    "Escape must dismiss AppContext popover (Bug 4)"
                );
            });

            // 2. Escape dismisses ClockContext (Bug 4)
            cx.update(|cx| {
                model.update(cx, |st, cx| {
                    st.open_clock_context_menu(anchor, cx);
                });
            });
            draw(cx);
            dispatch(cx, key_down("escape"));
            cx.update(|cx| {
                assert!(
                    matches!(model.read(cx).popover, PopoverMode::Hidden),
                    "Escape must dismiss ClockContext popover (Bug 4)"
                );
            });

            // 3. Escape dismisses WindowPreview (Bug 4)
            cx.update(|cx| {
                model.update(cx, |st, cx| {
                    st.popover = PopoverMode::WindowPreview(PreviewContent {
                        anchor: PreviewAnchor {
                            signature: "application/x-vnd.Haiku-Terminal".into(),
                            path: "/boot/system/apps/Terminal".into(),
                            app_name: "Terminal".into(),
                            is_pinned: true,
                            team_ids: vec![42],
                            anchor_local: anchor,
                        },
                        windows: vec![PreviewWindowCard {
                            info: TeamWindowInfo {
                                token: 1001,
                                team: 42,
                                title: "Terminal — bash".into(),
                                is_minimized: false,
                                is_active: true,
                                workspaces: 1,
                                frame_w: 800.0,
                                frame_h: 500.0,
                            },
                            thumbnail: None,
                            content_hash: 0,
                        }],
                        page: 0,
                        current_ws: 0,
                        workspace_count: 4,
                    });
                    cx.notify();
                });
            });
            draw(cx);
            dispatch(cx, key_down("escape"));
            cx.update(|cx| {
                assert!(
                    matches!(model.read(cx).popover, PopoverMode::Hidden),
                    "Escape must dismiss WindowPreview popover (Bug 4)"
                );
            });

            // 4. Escape dismisses OverflowApps (Bug 4)
            cx.update(|cx| {
                model.update(cx, |st, cx| {
                    st.open_overflow_popover(
                        vec![RunningAppEntry {
                            signature: "application/x-vnd.Haiku-ActivityMonitor".into(),
                            path: "/boot/system/apps/ActivityMonitor".into(),
                            name: "ActivityMonitor".into(),
                            team_ids: vec![77],
                            active: false,
                            window_count: 1,
                            active_window_title: String::new(),
                            custom_icon_team: None,
                            custom_icon_gen: 0,
                        }],
                        anchor,
                        cx,
                    );
                });
            });
            draw(cx);
            dispatch(cx, key_down("escape"));
            cx.update(|cx| {
                assert!(
                    matches!(model.read(cx).popover, PopoverMode::Hidden),
                    "Escape must dismiss OverflowApps popover (Bug 4)"
                );
            });

            // 5. AppContext Unpin click mutates PinnedStore and hides popover
            cx.update(|cx| {
                model.update(cx, |st, cx| {
                    st.open_context_menu(
                        ContextMenuTarget {
                            signature: "application/x-vnd.Haiku-Terminal".into(),
                            path: "/boot/system/apps/Terminal".into(),
                            name: "Terminal".into(),
                            is_pinned: true,
                            pinned_index: Some(0),
                            pinned_total: 3,
                            running: false,
                            team_ids: Vec::new(),
                            anchor_local: anchor,
                        },
                        cx,
                    );
                });
            });
            draw(cx);
            // Layout in render_context_menu: p(8) + header (~26px) + row 0 (Open) + row 1 (New Window) + row 2 (Unpin)
            let mm = cx.update(|cx| model.read(cx).menu_metrics());
            let unpin_y = 8.0 + (mm.item_font * 1.4 + 8.0) + 2.0 * (mm.row_h + 2.0) + mm.row_h * 0.5;
            dispatch(cx, mouse_down(MouseButton::Left, 80.0, unpin_y));
            cx.update(|cx| {
                let st = model.read(cx);
                assert!(
                    !st.pinned_store.is_pinned(
                        "application/x-vnd.Haiku-Terminal",
                        "/boot/system/apps/Terminal",
                    ),
                    "clicking Unpin in AppContext must remove app from PinnedStore"
                );
                assert!(matches!(st.popover, PopoverMode::Hidden));
            });

            cx.update(|cx| {
                model.update(cx, |m, _| {
                    m.live_preview.shutdown();
                    m.preview_session.close();
                });
                passed_task.set(true);
                cx.quit();
            });
        })
        .detach();
    });

    let _ = std::fs::remove_dir_all(&dir);
    assert!(passed.get(), "popover escape/context headless test did not complete");
}

#[test]
fn popover_renku_menu_hidpi_fills_viewport_and_scrolls_to_bottom() {
    let dir = fresh_temp_dir("popover_hidpi_scroll");
    let platform = RenkuPlatform::new_headless_software(2);
    let platform_run = platform.clone();
    let passed = Rc::new(Cell::new(false));
    let passed_run = passed.clone();
    let dir_run = dir.clone();

    Application::with_platform(platform).run(move |cx| {
        let model = build_test_model(
            platform_run,
            &dir_run,
            DeskbarSettings::default(),
            sample_pins(),
            cx,
        );
        let apps: Vec<MenuAppEntry> = (0..30)
            .map(|i| MenuAppEntry {
                name: format!("App {i:02}"),
                path: format!("/boot/system/apps/App{i:02}"),
                is_preference: false,
                is_folder: false,
                children: Vec::new(),
            })
            .collect();

        model.update(cx, |st, _| {
            st.screen.bounds = ScreenRect::new(0.0, 0.0, 2048.0, 1280.0);
            st.menu_font_size = 18.0;
            st.menu_apps = apps;
        });

        let (pop_w, pop_h) = model
            .read(cx)
            .menu_metrics()
            .renku_menu_size(2048.0, 1280.0);
        let model_win = model.clone();
        let open_task = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(pop_w), px(pop_h)),
                ))),
                titlebar: None,
                ..Default::default()
            },
            move |window, cx| {
                let any = window.window_handle();
                model_win.update(cx, |m, _| {
                    m.popover_handle = Some(any);
                    m.popover = PopoverMode::RenkuMenu {
                        section: MenuSection::Applications,
                        anchor_local: ScreenRect::new(8.0, 4.0, 104.0, 36.0),
                    };
                });
                cx.new(|cx| PopoverView::new(model_win.clone(), cx))
            },
        );

        let passed_task = passed_run.clone();
        cx.spawn(async move |cx| {
            let pop_handle = open_task.await.unwrap();
            let pop_any: gpui::AnyWindowHandle = pop_handle.into();
            let draw = |cx: &mut gpui::AsyncApp| {
                let _ = cx.update_window(pop_any, |_, window, cx| {
                    let _ = window.draw(cx);
                });
            };
            let dispatch = |cx: &mut gpui::AsyncApp, ev: PlatformInput| {
                let _ = cx.update_window(pop_any, |_, window, cx| {
                    window.dispatch_event(ev, cx);
                });
            };

            draw(cx);

            let (visible_rows, max_scroll, list_h) = cx.update(|cx| {
                let pane = model
                    .update(cx, |st, _| st.prepare_active_menu_pane(MenuSection::Applications));
                let mm = model.read(cx).menu_metrics();
                let expected_rows = mm.visible_menu_rows(pop_h, false);
                assert_eq!(pane.visible_rows, expected_rows);
                assert!(
                    pane.visible_rows >= 12,
                    "HiDPI 18px RenkuMenu must fill viewport with >=12 visible rows, got {}",
                    pane.visible_rows
                );
                assert_eq!(pane.rows.len(), pane.visible_rows);
                let list_h = mm.menu_list_height(pop_h, false);
                assert!(list_h > 500.0);
                (pane.visible_rows, pane.max_scroll, list_h)
            });

            // Scroll down via real mouse wheel events until reaching bottom
            for _ in 0..15 {
                dispatch(
                    cx,
                    PlatformInput::Scroll(ScrollEvent {
                        position: Point::new(px(pop_w * 0.5), px(pop_h * 0.5)),
                        delta: ScrollDelta::Lines(Point::new(0.0, -1.0)),
                        modifiers: Modifiers::default(),
                        touch_phase: TouchPhase::Moved,
                        source: ScrollSource::default(),
                    }),
                );
                draw(cx);
            }

            cx.update(|cx| {
                let pane = model
                    .update(cx, |st, _| st.prepare_active_menu_pane(MenuSection::Applications));
                assert_eq!(pane.scroll_offset, max_scroll);
                let (top_frac, thumb_frac) = renku_deskbar::menu::MenuMetrics::scrollbar_thumb_fractions(
                    pane.total_entries,
                    visible_rows,
                    pane.scroll_offset,
                    list_h,
                );
                assert!(
                    (top_frac + thumb_frac - 1.0).abs() < 1e-5,
                    "scrollbar thumb must reach exact bottom of full-height track (got top={top_frac}, h={thumb_frac})"
                );
            });

            cx.update(|cx| {
                model.update(cx, |m, _| {
                    m.live_preview.shutdown();
                    m.preview_session.close();
                });
                passed_task.set(true);
                cx.quit();
            });
        })
        .detach();
    });

    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        passed.get(),
        "HiDPI RenkuMenu scroll/viewport headless test did not complete"
    );
}

#[test]
fn popover_renku_menu_search_caret_empty_cta_and_interactive_scrollbar() {
    let dir = fresh_temp_dir("popover_caret_cta_scroll");
    let platform = RenkuPlatform::new_headless_software(2);
    let platform_run = platform.clone();
    let passed = Rc::new(Cell::new(false));
    let passed_run = passed.clone();
    let dir_run = dir.clone();

    Application::with_platform(platform).run(move |cx| {
        let model = build_test_model(
            platform_run,
            &dir_run,
            DeskbarSettings::default(),
            sample_pins(),
            cx,
        );
        let apps: Vec<MenuAppEntry> = (0..30)
            .map(|i| MenuAppEntry {
                name: format!("App {i:02}"),
                path: format!("/boot/system/apps/App{i:02}"),
                is_preference: false,
                is_folder: false,
                children: Vec::new(),
            })
            .collect();
        model.update(cx, |st, _| {
            st.screen.bounds = ScreenRect::new(0.0, 0.0, 2048.0, 1280.0);
            st.menu_font_size = 18.0;
            st.menu_apps = apps;
        });

        let (pop_w, pop_h) = model
            .read(cx)
            .menu_metrics()
            .renku_menu_size(2048.0, 1280.0);
        let model_win = model.clone();
        let open_task = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(pop_w), px(pop_h)),
                ))),
                titlebar: None,
                ..Default::default()
            },
            move |window, cx| {
                let any = window.window_handle();
                model_win.update(cx, |m, _| {
                    m.popover_handle = Some(any);
                    m.popover = PopoverMode::RenkuMenu {
                        section: MenuSection::Applications,
                        anchor_local: ScreenRect::new(8.0, 4.0, 104.0, 36.0),
                    };
                });
                cx.new(|cx| PopoverView::new(model_win.clone(), cx))
            },
        );

        let passed_task = passed_run.clone();
        cx.spawn(async move |cx| {
            let pop_handle = open_task.await.unwrap();
            let pop_any: gpui::AnyWindowHandle = pop_handle.into();
            let draw = |cx: &mut gpui::AsyncApp| {
                let _ = cx.update_window(pop_any, |_, window, cx| {
                    let _ = window.draw(cx);
                });
            };
            let dispatch = |cx: &mut gpui::AsyncApp, ev: PlatformInput| {
                let _ = cx.update_window(pop_any, |_, window, cx| {
                    window.dispatch_event(ev, cx);
                });
            };

            draw(cx);

            // 1. Caret is armed & visible on RenkuMenu Applications search bar
            let _ = pop_handle.update(cx, |view, _, _| {
                assert!(
                    view.is_search_caret_armed(),
                    "search caret blink timer must arm when RenkuMenu search bar is visible"
                );
                assert!(
                    view.is_search_caret_visible(),
                    "search caret must start solid visible"
                );
            });

            // 2. Interactive scrollbar: click bottom track to page down, then drag thumb
            let mm = cx.update(|cx| model.read(cx).menu_metrics());
            let list_top = 10.0 + mm.tab_h + 6.0 + mm.search_h + 5.0;
            let list_h = mm.menu_list_height(pop_h, false);
            let sb_x = pop_w - 13.0;
            dispatch(cx, mouse_down(MouseButton::Left, sb_x, list_top + list_h - 20.0));
            draw(cx);
            let paged_offset = cx.update(|cx| model.read(cx).menu_nav.scroll_offset());
            assert!(
                paged_offset > 0,
                "clicking below scrollbar thumb must page down (got offset={paged_offset})"
            );

            // Click above thumb to page back to top
            dispatch(cx, mouse_down(MouseButton::Left, sb_x, list_top + 10.0));
            draw(cx);
            let back_offset = cx.update(|cx| model.read(cx).menu_nav.scroll_offset());
            assert_eq!(
                back_offset, 0,
                "clicking above scrollbar thumb must page back up to 0"
            );

            // Drag scrollbar thumb down and release
            let thumb_y = list_top + 20.0;
            dispatch(cx, mouse_down(MouseButton::Left, sb_x, thumb_y));
            dispatch(
                cx,
                mouse_move(Some(MouseButton::Left), sb_x, thumb_y + list_h * 0.5),
            );
            dispatch(
                cx,
                mouse_up(MouseButton::Left, sb_x, thumb_y + list_h * 0.5),
            );
            draw(cx);
            let dragged_offset = cx.update(|cx| model.read(cx).menu_nav.scroll_offset());
            assert!(
                dragged_offset > 0,
                "dragging scrollbar thumb must scroll the menu list (got offset={dragged_offset})"
            );

            // 3. Type unmatched query -> empty state with inline "Clear Search" button
            for ch in ["z", "z", "z", "z"] {
                dispatch(cx, key_char(ch));
            }
            draw(cx);
            cx.update(|cx| {
                let st = model.read(cx);
                assert_eq!(st.menu_search, "zzzz");
            });
            let _ = pop_handle.update(cx, |view, _, _| {
                assert!(view.is_search_caret_visible());
            });
            // Scan vertically through centered empty state to click "Clear Search" CTA
            let mut cleared_via_cta = false;
            let mut y = list_top + list_h * 0.35;
            while y < list_top + list_h * 0.75 {
                dispatch(cx, mouse_down(MouseButton::Left, pop_w * 0.5, y));
                draw(cx);
                if cx.update(|cx| model.read(cx).menu_search.is_empty()) {
                    cleared_via_cta = true;
                    break;
                }
                y += 10.0;
            }
            assert!(
                cleared_via_cta,
                "clicking inline 'Clear Search' button in empty state must clear menu_search"
            );
            let _ = pop_handle.update(cx, |view, _, _| {
                assert!(view.is_search_caret_armed());
                assert!(view.is_search_caret_visible());
            });

            // 4. Switching to Position tab hides search bar and disarms caret to 0 Hz
            cx.update(|cx| {
                model.update(cx, |st, cx| {
                    st.popover = PopoverMode::RenkuMenu {
                        section: MenuSection::Position,
                        anchor_local: ScreenRect::new(8.0, 4.0, 104.0, 36.0),
                    };
                    cx.notify();
                });
            });
            draw(cx);
            let _ = pop_handle.update(cx, |view, _, _| {
                assert!(
                    !view.is_search_caret_armed(),
                    "caret blink timer must disarm to 0 Hz on Position tab"
                );
            });

            // 5. Switching back to Applications re-arms caret, and closing popover disarms to 0 Hz
            cx.update(|cx| {
                model.update(cx, |st, cx| {
                    st.popover = PopoverMode::RenkuMenu {
                        section: MenuSection::Applications,
                        anchor_local: ScreenRect::new(8.0, 4.0, 104.0, 36.0),
                    };
                    cx.notify();
                });
            });
            draw(cx);
            let _ = pop_handle.update(cx, |view, _, _| {
                assert!(
                    view.is_search_caret_armed(),
                    "caret blink timer must re-arm when returning to Applications tab"
                );
            });

            cx.update(|cx| {
                model.update(cx, |st, cx| {
                    st.hide_popover(cx);
                });
            });
            let _ = pop_handle.update(cx, |view, _, _| {
                assert!(
                    !view.is_search_caret_armed(),
                    "caret blink timer must disarm immediately to 0 Hz when popover closes"
                );
            });

            cx.update(|cx| {
                model.update(cx, |m, _| {
                    m.live_preview.shutdown();
                    m.preview_session.close();
                });
                passed_task.set(true);
                cx.quit();
            });
        })
        .detach();
    });

    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        passed.get(),
        "caret, empty-search CTA, and interactive scrollbar test did not complete"
    );
}
