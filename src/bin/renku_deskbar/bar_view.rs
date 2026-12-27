// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Primary Deskbar surface (`Window 0`) supporting all 6 native RenkuOS screen
//! positions (horizontal Top/Bottom and vertical corner rails).

use crate::model::DeskbarModel;
use crate::types::{
    ContextMenuTarget, DRAG_THRESHOLD_PX, HAIKU_GOLD_HEX, PinDragState, PopoverMode,
    RENKU_BLUE_HEX, ShellApp, render_app_fallback_badge, rgb_alpha,
};
use gpui::prelude::FluentBuilder;
use gpui::{
    Context, Entity, FocusHandle, ImageSource, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement, Render, RenderImage, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, img, px, rgb, rgba,
};
use renku_deskbar::icons::{DeskbarIcon, deskbar_icon_image};
use renku_deskbar::pinned::{PinnedSlot, RunningAppEntry};
use renku_deskbar::position::{DeskbarPosition, ScreenRect};
use renku_deskbar::preview::{HoverTransition, PreviewAnchor, reconcile_anchor_with_pointer};
use renku_deskbar::replicants::{
    HORIZONTAL_TRAY_HEIGHT, VERTICAL_CLOCK_ROW_HEIGHT, VERTICAL_HEADER_HEIGHT,
    VERTICAL_STATUS_GAP_Y, VERTICAL_STATUS_PADDING_Y, clock_box_width,
    compute_tray_frame_horizontal, compute_tray_frame_vertical, vertical_status_tray_height,
};
use std::sync::Arc;
use std::time::Duration;

pub struct DeskbarView {
    model: Entity<DeskbarModel>,
    focus_handle: FocusHandle,
    _sub: Subscription,
}

impl DeskbarView {
    pub fn new(model: Entity<DeskbarModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let _sub = cx.observe(&model, |_, _, cx| cx.notify());
        let model_loop = model.clone();

        // Adaptive event-driven sync task: ticks at 40ms while a popover or
        // hover timer is active (instant outside-click & roll-out dismissal),
        // and sleeps 250ms when idle with zero idle redraws and zero OS thread churn.
        cx.spawn_in(window, async move |_this, cx| {
            let mut sleep_ms = 250u64;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(sleep_ms))
                    .await;
                let next_sleep = cx.update(|_window, cx| {
                    model_loop.update(cx, |m, cx| m.tick(cx))
                });
                match next_sleep {
                    Ok(ms) => sleep_ms = ms,
                    Err(_) => break,
                }
            }
        })
        .detach();

        Self {
            model,
            focus_handle,
            _sub,
        }
    }

    fn render_horizontal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (
            p,
            pos,
            menu_open,
            bar_w,
            bar_h,
            replicant_metrics,
            show_date,
            show_seconds,
            date_text,
            time_text,
            pinned_items,
            running_items,
            drag_state,
        ) = self.model.update(cx, |st, _| {
            let p = st.palette();
            let pos = st.settings.position;
            let menu_open = matches!(st.popover, PopoverMode::RenkuMenu { .. });
            let tray = st.tray;
            let bar_w = st.bar_rect.w;
            let bar_h = st.bar_rect.h;
            let replicant_metrics = st.replicants;
            let show_date = st.settings.show_date;
            let show_seconds = st.settings.show_seconds;
            let date_text = st
                .catalog
                .format_short_date(tray.weekday_sun0, tray.day, tray.month);
            let time_text = if show_seconds {
                format!("{:02}:{:02}:{:02}", tray.hour, tray.minute, tray.second)
            } else {
                format!("{:02}:{:02}", tray.hour, tray.minute)
            };
            let pinned_items: Vec<(usize, PinnedSlot, Option<Arc<RenderImage>>)> = st
                .pinned_slots
                .clone()
                .into_iter()
                .enumerate()
                .map(|(i, slot)| {
                    let ic = st.icon_for(&slot.app.path, &slot.app.signature);
                    (i, slot, ic)
                })
                .collect();
            let running_items: Vec<(usize, RunningAppEntry, Option<Arc<RenderImage>>)> = st
                .running_apps
                .clone()
                .into_iter()
                .enumerate()
                .map(|(i, app)| {
                    let ic = st.icon_for(&app.path, &app.signature);
                    (i, app, ic)
                })
                .collect();
            let drag_state = st.pin_drag.clone();
            (
                p,
                pos,
                menu_open,
                bar_w,
                bar_h,
                replicant_metrics,
                show_date,
                show_seconds,
                date_text,
                time_text,
                pinned_items,
                running_items,
                drag_state,
            )
        });
        let total_pins = pinned_items.len();

        let m_root = self.model.clone();
        let mut bar = div()
            .id("renku-deskbar-h")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(rgb(p.bar_bg))
            .when(pos == DeskbarPosition::Bottom, |d| {
                d.border_t_1().border_color(rgb(p.bar_border))
            })
            .when(pos == DeskbarPosition::Top, |d| {
                d.border_b_1().border_color(rgb(p.bar_border))
            })
            .px(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .on_mouse_move({
                let m = m_root.clone();
                move |ev: &MouseMoveEvent, _, cx| {
                    m.update(cx, |st, cx| {
                        let Some(drag) = st.pin_drag.as_mut() else {
                            return;
                        };
                        let mx: f32 = ev.position.x.into();
                        let my: f32 = ev.position.y.into();
                        if !drag.active
                            && ((mx - drag.start_x).hypot(my - drag.start_y) >= DRAG_THRESHOLD_PX)
                        {
                            drag.active = true;
                            cx.notify();
                        }
                    });
                }
            })
            .on_mouse_up(MouseButton::Left, {
                let m = m_root.clone();
                move |_, _, cx| {
                    m.update(cx, |st, cx| {
                        let Some(drag) = st.pin_drag.take() else {
                            return;
                        };
                        if drag.active {
                            if let Some(current_from) =
                                st.pinned_store.index_of(&drag.signature, &drag.path)
                                && current_from != drag.over_idx
                                && st.pinned_store.move_index(current_from, drag.over_idx)
                            {
                                st.commit_pin_mutation(false, cx);
                            } else {
                                cx.notify();
                            }
                        } else {
                            st.activate_or_launch_app(
                                &drag.path,
                                &drag.signature,
                                &drag.team_ids,
                                cx,
                            );
                        }
                    });
                }
            })
            .on_mouse_down(MouseButton::Left, {
                let m = m_root.clone();
                move |_, _, cx| {
                    m.update(cx, |st, cx| {
                        if st.is_popover_open() {
                            let _ = st.hover_ctrl.dismiss();
                            st.hide_popover(cx);
                        }
                    });
                }
            })
            .on_hover({
                let m = m_root.clone();
                move |hovering: &bool, _, cx| {
                    if !*hovering {
                        m.update(cx, |st, _| st.hover_ctrl.on_icon_leave());
                    }
                }
            });

        // LEFT: RenkuOS Leaf Menu + Spotlight + Mission Control
        let left_cluster = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .flex_shrink_0()
            .child(
                div()
                    .id("db-renku-menu-btn")
                    .cursor_pointer()
                    .w(px(104.0))
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded(px(6.0))
                    .bg(rgba(if menu_open {
                        p.btn_active_rgba
                    } else {
                        0x0000_0000
                    }))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(7.0))
                    .on_mouse_down(MouseButton::Left, {
                        let m = self.model.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            m.update(cx, |st, cx| {
                                st.toggle_renku_menu(ScreenRect::new(8.0, 4.0, 108.0, 36.0), cx);
                            });
                        }
                    })
                    .child(
                        img(deskbar_icon_image(DeskbarIcon::RenkuLeaf, 19, p.text))
                            .w(px(19.0))
                            .h(px(19.0)),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(rgb(p.text))
                            .whitespace_nowrap()
                            .child("RenkuOS"),
                    ),
            )
            .child(
                div()
                    .id("db-spotlight-btn")
                    .cursor_pointer()
                    .w(px(30.0))
                    .h(px(30.0))
                    .rounded(px(6.0))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_mouse_down(MouseButton::Left, {
                        let m = self.model.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            m.update(cx, |st, cx| {
                                st.launch_shell_overlay(ShellApp::Spotlight, cx);
                            });
                        }
                    })
                    .child(
                        img(deskbar_icon_image(DeskbarIcon::Spotlight, 16, p.text))
                            .w(px(16.0))
                            .h(px(16.0)),
                    ),
            )
            .child(
                div()
                    .id("db-mc-btn")
                    .cursor_pointer()
                    .w(px(30.0))
                    .h(px(30.0))
                    .rounded(px(6.0))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_mouse_down(MouseButton::Left, {
                        let m = self.model.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            m.update(cx, |st, cx| {
                                st.launch_shell_overlay(ShellApp::MissionControl, cx);
                            });
                        }
                    })
                    .child(
                        img(deskbar_icon_image(DeskbarIcon::MissionControl, 16, p.text))
                            .w(px(16.0))
                            .h(px(16.0)),
                    ),
            )
            .child(div().w(px(1.0)).h(px(22.0)).mx(px(4.0)).bg(rgb(p.divider)));

        // CENTER: Pinned Apps Strip + Divider + Unpinned Running App Pills
        let mut center = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .overflow_hidden();

        let pin_base_x = 199.0f32;
        for (idx, slot, icon_opt) in pinned_items {
            let icon_x = pin_base_x + (idx as f32) * 42.0;
            let anchor_rect = ScreenRect::new(icon_x, 3.0, 38.0, 38.0);
            let is_drag_target = drag_state
                .as_ref()
                .is_some_and(|d| d.active && d.over_idx == idx);
            let slot_for_click = slot.clone();
            let slot_for_rclick = slot.clone();
            let slot_for_hover = slot.clone();

            let mut tile = div()
                .id(("db-pin-h", idx))
                .cursor_pointer()
                .relative()
                .w(px(38.0))
                .h(px(36.0))
                .rounded(px(7.0))
                .bg(rgba(if slot.active {
                    p.btn_active_rgba
                } else {
                    0x0000_0000
                }))
                .when(is_drag_target, |d| {
                    d.border_1().border_color(rgb(HAIKU_GOLD_HEX))
                })
                .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .on_hover({
                    let m = self.model.clone();
                    move |hovering: &bool, window, cx| {
                        let mp = window.mouse_position();
                        m.update(cx, |st, cx| {
                            if let Some(drag) = st.pin_drag.as_mut()
                                && drag.active
                                && *hovering
                            {
                                drag.over_idx = idx;
                                cx.notify();
                                return;
                            }
                            if *hovering {
                                if slot_for_hover.running && st.settings.show_window_previews {
                                    let resolved_anchor = reconcile_anchor_with_pointer(
                                        anchor_rect,
                                        f32::from(mp.x),
                                        f32::from(mp.y),
                                    );
                                    let anchor = PreviewAnchor {
                                        signature: slot_for_hover.app.signature.clone(),
                                        path: slot_for_hover.app.path.clone(),
                                        app_name: slot_for_hover.app.display_name.clone(),
                                        is_pinned: true,
                                        team_ids: slot_for_hover.team_ids.clone(),
                                        anchor_local: resolved_anchor,
                                    };
                                    st.manual_preview_lock = false;
                                    if let HoverTransition::Open(a) =
                                        st.hover_ctrl.on_icon_enter(anchor)
                                    {
                                        st.open_preview_popover(a, cx);
                                    }
                                } else {
                                    st.hover_ctrl.on_icon_leave();
                                }
                            } else {
                                st.hover_ctrl.on_icon_leave_for(
                                    &slot_for_hover.app.signature,
                                    &slot_for_hover.app.path,
                                );
                            }
                        });
                    }
                })
                .on_mouse_down(MouseButton::Left, {
                    let m = self.model.clone();
                    move |ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let sx: f32 = ev.position.x.into();
                        let sy: f32 = ev.position.y.into();
                        m.update(cx, |st, cx| {
                            if st.is_popover_open() {
                                let _ = st.hover_ctrl.dismiss();
                                st.hide_popover(cx);
                            }
                            st.pin_drag = Some(PinDragState {
                                start_x: sx,
                                start_y: sy,
                                active: false,
                                over_idx: idx,
                                path: slot_for_click.app.path.clone(),
                                signature: slot_for_click.app.signature.clone(),
                                team_ids: slot_for_click.team_ids.clone(),
                            });
                        });
                    }
                })
                .on_mouse_down(MouseButton::Right, {
                    let m = self.model.clone();
                    move |ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let resolved = reconcile_anchor_with_pointer(
                            anchor_rect,
                            f32::from(ev.position.x),
                            f32::from(ev.position.y),
                        );
                        m.update(cx, |st, cx| {
                            st.open_context_menu(
                                ContextMenuTarget {
                                    signature: slot_for_rclick.app.signature.clone(),
                                    path: slot_for_rclick.app.path.clone(),
                                    name: slot_for_rclick.app.display_name.clone(),
                                    is_pinned: true,
                                    pinned_index: Some(idx),
                                    pinned_total: total_pins,
                                    running: slot_for_rclick.running,
                                    team_ids: slot_for_rclick.team_ids.clone(),
                                    anchor_local: resolved,
                                },
                                cx,
                            );
                        });
                    }
                });

            if let Some(ic) = icon_opt {
                tile = tile.child(img(ImageSource::Render(ic)).w(px(26.0)).h(px(26.0)));
            } else {
                tile = tile.child(render_app_fallback_badge(&slot.app.display_name, 26.0));
            }

            if slot.running {
                let indicator_col = if slot.active {
                    HAIKU_GOLD_HEX
                } else {
                    RENKU_BLUE_HEX
                };
                let indicator_w = if slot.active { 16.0 } else { 8.0 };
                tile = tile.child(
                    div()
                        .absolute()
                        .bottom(px(1.5))
                        .w(px(indicator_w))
                        .h(px(3.0))
                        .rounded(px(2.0))
                        .bg(rgb(indicator_col)),
                );
            }
            center = center.child(tile);
        }

        if !running_items.is_empty() {
            center = center.child(div().w(px(1.0)).h(px(22.0)).mx(px(4.0)).bg(rgb(p.divider)));
            let run_base_x = pin_base_x + (total_pins as f32) * 42.0 + 14.0;
            for (idx, app, icon_opt) in running_items {
                let pill_x = run_base_x + (idx as f32) * 140.0;
                let anchor_rect = ScreenRect::new(pill_x, 5.0, 134.0, 34.0);
                let app_click = app.clone();
                let app_rclick = app.clone();
                let app_hover = app.clone();

                let mut pill = div()
                    .id(("db-run-h", idx))
                    .cursor_pointer()
                    .relative()
                    .h(px(30.0))
                    .max_w(px(156.0))
                    .px(px(9.0))
                    .rounded(px(6.0))
                    .bg(rgba(if app.active {
                        p.btn_active_rgba
                    } else {
                        p.pill_bg_rgba
                    }))
                    .border_1()
                    .border_color(if app.active {
                        rgba(rgb_alpha(HAIKU_GOLD_HEX, 0.92))
                    } else {
                        rgba(p.pill_border_rgba)
                    })
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .on_hover({
                        let m = self.model.clone();
                        move |hovering: &bool, window, cx| {
                            let mp = window.mouse_position();
                            m.update(cx, |st, cx| {
                                if *hovering && st.settings.show_window_previews {
                                    let resolved_anchor = reconcile_anchor_with_pointer(
                                        anchor_rect,
                                        f32::from(mp.x),
                                        f32::from(mp.y),
                                    );
                                    let anchor = PreviewAnchor {
                                        signature: app_hover.signature.clone(),
                                        path: app_hover.path.clone(),
                                        app_name: app_hover.name.clone(),
                                        is_pinned: false,
                                        team_ids: app_hover.team_ids.clone(),
                                        anchor_local: resolved_anchor,
                                    };
                                    st.manual_preview_lock = false;
                                    if let HoverTransition::Open(a) =
                                        st.hover_ctrl.on_icon_enter(anchor)
                                    {
                                        st.open_preview_popover(a, cx);
                                    }
                                } else {
                                    st.hover_ctrl.on_icon_leave_for(
                                        &app_hover.signature,
                                        &app_hover.path,
                                    );
                                }
                            });
                        }
                    })
                    .on_mouse_down(MouseButton::Left, {
                        let m = self.model.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            m.update(cx, |st, cx| {
                                st.activate_or_launch_app(
                                    &app_click.path,
                                    &app_click.signature,
                                    &app_click.team_ids,
                                    cx,
                                );
                            });
                        }
                    })
                    .on_mouse_down(MouseButton::Right, {
                        let m = self.model.clone();
                        move |ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            let resolved = reconcile_anchor_with_pointer(
                                anchor_rect,
                                f32::from(ev.position.x),
                                f32::from(ev.position.y),
                            );
                            m.update(cx, |st, cx| {
                                st.open_context_menu(
                                    ContextMenuTarget {
                                        signature: app_rclick.signature.clone(),
                                        path: app_rclick.path.clone(),
                                        name: app_rclick.name.clone(),
                                        is_pinned: false,
                                        pinned_index: None,
                                        pinned_total: total_pins,
                                        running: true,
                                        team_ids: app_rclick.team_ids.clone(),
                                        anchor_local: resolved,
                                    },
                                    cx,
                                );
                            });
                        }
                    });

                if let Some(ic) = icon_opt {
                    pill = pill.child(
                        img(ImageSource::Render(ic))
                            .w(px(18.0))
                            .h(px(18.0))
                            .flex_shrink_0(),
                    );
                }
                pill = pill.child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(12.0))
                        .text_color(rgb(p.text))
                        .child(SharedString::from(app.name)),
                );
                center = center.child(pill);
            }
        }

        // RIGHT: Native Haiku BShelf Replicant Tray ("Status") spacer + Divider + Clock/Date
        let clock_w = clock_box_width(show_date, show_seconds);
        let tray_frame = compute_tray_frame_horizontal(
            bar_w,
            bar_h,
            clock_w,
            replicant_metrics.content_w,
        );

        let mut right_tray = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .flex_shrink_0();

        if let Some(tf) = tray_frame {
            right_tray = right_tray
                .child(
                    div()
                        .id("db-replicant-slot-h")
                        .w(px(tf.w))
                        .h(px(HORIZONTAL_TRAY_HEIGHT))
                        .flex_shrink_0(),
                )
                .child(div().w(px(1.0)).h(px(22.0)).bg(rgb(p.divider)));
        }

        let mut clock_box = div()
            .id("db-clock-btn")
            .cursor_pointer()
            .w(px(clock_w))
            .h(px(34.0))
            .px(px(6.0))
            .rounded(px(6.0))
            .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
            .flex()
            .flex_col()
            .items_end()
            .justify_center()
            .gap(px(1.0))
            .on_mouse_down(MouseButton::Left, {
                let m = self.model.clone();
                move |_, _, cx| {
                    cx.stop_propagation();
                    m.update(cx, |st, cx| {
                        st.launch_shell_overlay(ShellApp::NotificationCenter, cx);
                    });
                }
            })
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(14.0))
                    .text_color(rgb(p.text))
                    .whitespace_nowrap()
                    .child(SharedString::from(time_text)),
            );
        if show_date {
            clock_box = clock_box.child(
                div()
                    .text_size(px(10.0))
                    .line_height(px(12.0))
                    .text_color(rgb(p.subtext))
                    .whitespace_nowrap()
                    .child(SharedString::from(date_text)),
            );
        }
        right_tray = right_tray.child(clock_box);

        bar = bar.child(left_cluster).child(center).child(right_tray);
        bar
    }

    fn render_vertical(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (
            p,
            pos,
            is_top_anchor,
            menu_open,
            bar_w,
            bar_h,
            replicant_metrics,
            expanded,
            show_date,
            date_text,
            time_text,
            pinned_items,
            running_items,
        ) = self.model.update(cx, |st, _| {
            let p = st.palette();
            let pos = st.settings.position;
            let is_top_anchor = pos.is_top();
            let menu_open = matches!(st.popover, PopoverMode::RenkuMenu { .. });
            let tray = st.tray;
            let bar_w = st.bar_rect.w;
            let bar_h = st.bar_rect.h;
            let replicant_metrics = st.replicants;
            let expanded = st.settings.expanded;
            let show_date = st.settings.show_date;
            let show_seconds = st.settings.show_seconds;
            let date_text = st
                .catalog
                .format_short_date(tray.weekday_sun0, tray.day, tray.month);
            let time_text = if show_seconds {
                format!("{:02}:{:02}:{:02}", tray.hour, tray.minute, tray.second)
            } else {
                format!("{:02}:{:02}", tray.hour, tray.minute)
            };
            let pin_limit = if expanded { usize::MAX } else { 4 };
            let pinned_items: Vec<(usize, PinnedSlot, Option<Arc<RenderImage>>)> = st
                .pinned_slots
                .clone()
                .into_iter()
                .take(pin_limit)
                .enumerate()
                .map(|(i, slot)| {
                    let ic = st.icon_for(&slot.app.path, &slot.app.signature);
                    (i, slot, ic)
                })
                .collect();
            let running_items: Vec<(usize, RunningAppEntry, Option<Arc<RenderImage>>)> = if expanded
            {
                st.running_apps
                    .clone()
                    .into_iter()
                    .enumerate()
                    .map(|(i, app)| {
                        let ic = st.icon_for(&app.path, &app.signature);
                        (i, app, ic)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            (
                p,
                pos,
                is_top_anchor,
                menu_open,
                bar_w,
                bar_h,
                replicant_metrics,
                expanded,
                show_date,
                date_text,
                time_text,
                pinned_items,
                running_items,
            )
        });
        let _ = expanded;
        let total_pins = pinned_items.len();

        let menu_anchor_y = if is_top_anchor {
            8.0
        } else {
            (bar_h - 44.0).max(8.0)
        };
        let header = div()
            .w_full()
            .h(px(40.0))
            .px(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .id("db-v-menu-btn")
                    .cursor_pointer()
                    .h(px(30.0))
                    .px(px(7.0))
                    .rounded(px(6.0))
                    .bg(rgba(if menu_open {
                        p.btn_active_rgba
                    } else {
                        0x0000_0000
                    }))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .on_mouse_down(MouseButton::Left, {
                        let m = self.model.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            m.update(cx, |st, cx| {
                                st.toggle_renku_menu(
                                    ScreenRect::new(8.0, menu_anchor_y, 170.0, 32.0),
                                    cx,
                                );
                            });
                        }
                    })
                    .child(
                        img(deskbar_icon_image(DeskbarIcon::RenkuLeaf, 18, p.text))
                            .w(px(18.0))
                            .h(px(18.0)),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(rgb(p.text))
                            .whitespace_nowrap()
                            .child("RenkuOS"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        div()
                            .id("db-v-spot-btn")
                            .cursor_pointer()
                            .w(px(26.0))
                            .h(px(26.0))
                            .rounded(px(5.0))
                            .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_mouse_down(MouseButton::Left, {
                                let m = self.model.clone();
                                move |_, _, cx| {
                                    cx.stop_propagation();
                                    m.update(cx, |st, cx| {
                                        st.launch_shell_overlay(ShellApp::Spotlight, cx);
                                    });
                                }
                            })
                            .child(
                                img(deskbar_icon_image(DeskbarIcon::Spotlight, 14, p.text))
                                    .w(px(14.0))
                                    .h(px(14.0)),
                            ),
                    )
                    .child(
                        div()
                            .id("db-v-mc-btn")
                            .cursor_pointer()
                            .w(px(26.0))
                            .h(px(26.0))
                            .rounded(px(5.0))
                            .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_mouse_down(MouseButton::Left, {
                                let m = self.model.clone();
                                move |_, _, cx| {
                                    cx.stop_propagation();
                                    m.update(cx, |st, cx| {
                                        st.launch_shell_overlay(ShellApp::MissionControl, cx);
                                    });
                                }
                            })
                            .child(
                                img(deskbar_icon_image(DeskbarIcon::MissionControl, 14, p.text))
                                    .w(px(14.0))
                                    .h(px(14.0)),
                            ),
                    ),
            );

        // Native Haiku BShelf Replicant Tray ("Status") slot + Clock/Date strip
        let tray_frame_v =
            compute_tray_frame_vertical(bar_w, bar_h, pos, replicant_metrics.content_h);
        let status_tray_h =
            vertical_status_tray_height(tray_frame_v.map_or(0.0, |tf| tf.h));
        let mut status_tray = div()
            .w_full()
            .px(px(10.0))
            .py(px(VERTICAL_STATUS_PADDING_Y))
            .border_t_1()
            .border_b_1()
            .border_color(rgb(p.divider))
            .flex()
            .flex_col()
            .gap(px(VERTICAL_STATUS_GAP_Y));

        if let Some(tf) = tray_frame_v {
            status_tray = status_tray.child(
                div()
                    .id("db-replicant-slot-v")
                    .w_full()
                    .h(px(tf.h))
                    .flex_shrink_0(),
            );
        }

        let mut clock_row = div()
            .id("db-v-clock-row")
            .cursor_pointer()
            .w_full()
            .h(px(VERTICAL_CLOCK_ROW_HEIGHT))
            .rounded(px(4.0))
            .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .on_mouse_down(MouseButton::Left, {
                let m = self.model.clone();
                move |_, _, cx| {
                    cx.stop_propagation();
                    m.update(cx, |st, cx| {
                        st.launch_shell_overlay(ShellApp::NotificationCenter, cx);
                    });
                }
            })
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(p.text))
                    .whitespace_nowrap()
                    .child(SharedString::from(time_text)),
            );
        if show_date {
            clock_row = clock_row.child(
                div()
                    .text_size(px(10.5))
                    .text_color(rgb(p.subtext))
                    .whitespace_nowrap()
                    .child(SharedString::from(date_text)),
            );
        }
        status_tray = status_tray.child(clock_row);

        // Pinned Apps 4-column grid inside the vertical rail
        let pin_rows = total_pins.div_ceil(4).max(1) as f32;
        let pin_grid_h = pin_rows * 38.0 + (pin_rows - 1.0) * 4.0 + 16.0;
        let pin_base_y = if is_top_anchor {
            VERTICAL_HEADER_HEIGHT + status_tray_h + 8.0
        } else {
            (bar_h - VERTICAL_HEADER_HEIGHT - status_tray_h - pin_grid_h + 8.0).max(8.0)
        };
        let mut pin_grid = div()
            .w_full()
            .px(px(8.0))
            .py(px(8.0))
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(4.0));

        for (idx, slot, icon_opt) in pinned_items {
            let row = idx / 4;
            let anchor_rect = ScreenRect::new(8.0, pin_base_y + (row as f32) * 42.0, 172.0, 38.0);
            let slot_click = slot.clone();
            let slot_rclick = slot.clone();
            let slot_hover = slot.clone();

            let mut tile = div()
                .id(("db-pin-v", idx))
                .cursor_pointer()
                .relative()
                .w(px(39.0))
                .h(px(38.0))
                .rounded(px(7.0))
                .bg(rgba(if slot.active {
                    p.btn_active_rgba
                } else {
                    0x0000_0000
                }))
                .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                .flex()
                .items_center()
                .justify_center()
                .on_hover({
                    let m = self.model.clone();
                    move |hovering: &bool, window, cx| {
                        let mp = window.mouse_position();
                        m.update(cx, |st, cx| {
                            if *hovering
                                && slot_hover.running
                                && st.settings.show_window_previews
                            {
                                let resolved_anchor = reconcile_anchor_with_pointer(
                                    anchor_rect,
                                    f32::from(mp.x),
                                    f32::from(mp.y),
                                );
                                let anchor = PreviewAnchor {
                                    signature: slot_hover.app.signature.clone(),
                                    path: slot_hover.app.path.clone(),
                                    app_name: slot_hover.app.display_name.clone(),
                                    is_pinned: true,
                                    team_ids: slot_hover.team_ids.clone(),
                                    anchor_local: resolved_anchor,
                                };
                                st.manual_preview_lock = false;
                                if let HoverTransition::Open(a) =
                                    st.hover_ctrl.on_icon_enter(anchor)
                                {
                                    st.open_preview_popover(a, cx);
                                }
                            } else if *hovering {
                                st.hover_ctrl.on_icon_leave();
                            } else {
                                st.hover_ctrl.on_icon_leave_for(
                                    &slot_hover.app.signature,
                                    &slot_hover.app.path,
                                );
                            }
                        });
                    }
                })
                .on_mouse_down(MouseButton::Left, {
                    let m = self.model.clone();
                    move |_, _, cx| {
                        cx.stop_propagation();
                        m.update(cx, |st, cx| {
                            st.activate_or_launch_app(
                                &slot_click.app.path,
                                &slot_click.app.signature,
                                &slot_click.team_ids,
                                cx,
                            );
                        });
                    }
                })
                .on_mouse_down(MouseButton::Right, {
                    let m = self.model.clone();
                    move |ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let resolved = reconcile_anchor_with_pointer(
                            anchor_rect,
                            f32::from(ev.position.x),
                            f32::from(ev.position.y),
                        );
                        m.update(cx, |st, cx| {
                            st.open_context_menu(
                                ContextMenuTarget {
                                    signature: slot_rclick.app.signature.clone(),
                                    path: slot_rclick.app.path.clone(),
                                    name: slot_rclick.app.display_name.clone(),
                                    is_pinned: true,
                                    pinned_index: Some(idx),
                                    pinned_total: total_pins,
                                    running: slot_rclick.running,
                                    team_ids: slot_rclick.team_ids.clone(),
                                    anchor_local: resolved,
                                },
                                cx,
                            );
                        });
                    }
                });

            if let Some(ic) = icon_opt {
                tile = tile.child(img(ImageSource::Render(ic)).w(px(24.0)).h(px(24.0)));
            } else {
                tile = tile.child(render_app_fallback_badge(&slot.app.display_name, 24.0));
            }
            if slot.running {
                let col = if slot.active {
                    HAIKU_GOLD_HEX
                } else {
                    RENKU_BLUE_HEX
                };
                tile = tile.child(
                    div()
                        .absolute()
                        .bottom(px(2.0))
                        .w(px(if slot.active { 14.0 } else { 7.0 }))
                        .h(px(3.0))
                        .rounded(px(2.0))
                        .bg(rgb(col)),
                );
            }
            pin_grid = pin_grid.child(tile);
        }

        let has_running = !running_items.is_empty();
        let run_base_y = if is_top_anchor {
            pin_base_y + (total_pins.div_ceil(4) as f32) * 42.0 + 18.0
        } else {
            10.0
        };
        let mut running_col = div()
            .flex_1()
            .w_full()
            .px(px(6.0))
            .py(px(4.0))
            .flex()
            .flex_col()
            .gap(px(3.0))
            .overflow_hidden();

        for (idx, app, icon_opt) in running_items {
            let anchor_rect = ScreenRect::new(6.0, run_base_y + (idx as f32) * 34.0, 174.0, 30.0);
            let app_click = app.clone();
            let app_rclick = app.clone();
            let app_hover = app.clone();

            let mut row = div()
                .id(("db-run-v", idx))
                .cursor_pointer()
                .w_full()
                .h(px(30.0))
                .px(px(8.0))
                .rounded(px(5.0))
                .bg(rgba(if app.active {
                    p.btn_active_rgba
                } else {
                    p.pill_bg_rgba
                }))
                .border_1()
                .border_color(if app.active {
                    rgba(rgb_alpha(HAIKU_GOLD_HEX, 0.90))
                } else {
                    rgba(p.pill_border_rgba)
                })
                .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(7.0))
                .on_hover({
                    let m = self.model.clone();
                    move |hovering: &bool, window, cx| {
                        let mp = window.mouse_position();
                        m.update(cx, |st, cx| {
                            if *hovering && st.settings.show_window_previews {
                                let resolved_anchor = reconcile_anchor_with_pointer(
                                    anchor_rect,
                                    f32::from(mp.x),
                                    f32::from(mp.y),
                                );
                                let anchor = PreviewAnchor {
                                    signature: app_hover.signature.clone(),
                                    path: app_hover.path.clone(),
                                    app_name: app_hover.name.clone(),
                                    is_pinned: false,
                                    team_ids: app_hover.team_ids.clone(),
                                    anchor_local: resolved_anchor,
                                };
                                st.manual_preview_lock = false;
                                if let HoverTransition::Open(a) =
                                    st.hover_ctrl.on_icon_enter(anchor)
                                {
                                    st.open_preview_popover(a, cx);
                                }
                            } else {
                                st.hover_ctrl
                                    .on_icon_leave_for(&app_hover.signature, &app_hover.path);
                            }
                        });
                    }
                })
                .on_mouse_down(MouseButton::Left, {
                    let m = self.model.clone();
                    move |_, _, cx| {
                        cx.stop_propagation();
                        m.update(cx, |st, cx| {
                            st.activate_or_launch_app(
                                &app_click.path,
                                &app_click.signature,
                                &app_click.team_ids,
                                cx,
                            );
                        });
                    }
                })
                .on_mouse_down(MouseButton::Right, {
                    let m = self.model.clone();
                    move |ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let resolved = reconcile_anchor_with_pointer(
                            anchor_rect,
                            f32::from(ev.position.x),
                            f32::from(ev.position.y),
                        );
                        m.update(cx, |st, cx| {
                            st.open_context_menu(
                                ContextMenuTarget {
                                    signature: app_rclick.signature.clone(),
                                    path: app_rclick.path.clone(),
                                    name: app_rclick.name.clone(),
                                    is_pinned: false,
                                    pinned_index: None,
                                    pinned_total: total_pins,
                                    running: true,
                                    team_ids: app_rclick.team_ids.clone(),
                                    anchor_local: resolved,
                                },
                                cx,
                            );
                        });
                    }
                });

            if let Some(ic) = icon_opt {
                row = row.child(
                    img(ImageSource::Render(ic))
                        .w(px(16.0))
                        .h(px(16.0))
                        .flex_shrink_0(),
                );
            }
            row = row.child(
                div()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(12.0))
                    .text_color(rgb(p.text))
                    .child(SharedString::from(app.name)),
            );
            running_col = running_col.child(row);
        }

        let mut rail = div()
            .id("renku-deskbar-v")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(rgb(p.bar_bg))
            .when(pos.is_left(), |d| {
                d.border_r_1().border_color(rgb(p.bar_border))
            })
            .when(pos.is_right(), |d| {
                d.border_l_1().border_color(rgb(p.bar_border))
            })
            .when(pos.is_top(), |d| {
                d.border_b_1().border_color(rgb(p.bar_border))
            })
            .when(!pos.is_top(), |d| {
                d.border_t_1().border_color(rgb(p.bar_border)).justify_end()
            })
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, {
                let m = self.model.clone();
                move |_, _, cx| {
                    m.update(cx, |st, cx| {
                        if st.is_popover_open() {
                            let _ = st.hover_ctrl.dismiss();
                            st.hide_popover(cx);
                        }
                    });
                }
            })
            .on_hover({
                let m = self.model.clone();
                move |hovering: &bool, _, cx| {
                    if !*hovering {
                        m.update(cx, |st, _| st.hover_ctrl.on_icon_leave());
                    }
                }
            });

        if is_top_anchor {
            rail = rail.child(header).child(status_tray).child(pin_grid);
            if has_running {
                rail = rail
                    .child(div().w_full().h(px(1.0)).bg(rgb(p.divider)))
                    .child(running_col);
            }
        } else {
            if has_running {
                rail = rail
                    .child(running_col)
                    .child(div().w_full().h(px(1.0)).bg(rgb(p.divider)));
            }
            rail = rail.child(pin_grid).child(status_tray).child(header);
        }
        rail
    }
}

impl Render for DeskbarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stale: Vec<Arc<RenderImage>> = self.model.update(cx, |s, _| {
            std::mem::take(&mut s.stale_bar_images)
        });
        for img in stale {
            let _ = window.drop_image(img);
        }
        let horizontal = self.model.read(cx).settings.position.is_horizontal();
        if horizontal {
            self.render_horizontal(cx).into_any_element()
        } else {
            self.render_vertical(cx).into_any_element()
        }
    }
}
