// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Primary Deskbar surface (`Window 0`) supporting all 6 native RenkuOS screen
//! positions (horizontal Top/Bottom and vertical corner rails), configurable
//! density (`Compact` / `Standard` / `Large`), smart click & middle-click,
//! workspace indicator pill, horizontal `+N` overflow & vertical wheel scroll,
//! and context-aware drop targets.

use crate::model::DeskbarModel;
use crate::types::{
    AppDropTarget, ContextMenuTarget, HAIKU_GOLD_HEX, PinDragState, PopoverMode, RENKU_BLUE_HEX,
    ShellApp, render_app_fallback_badge, rgb_alpha,
};
use gpui::prelude::FluentBuilder;
use gpui::{
    Context, ElementId, Entity, FocusHandle, FontWeight, ImageSource, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, Render,
    RenderImage, ScrollDelta, ScrollEvent, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Window, div, img, px, rgb, rgba,
};
use renku_deskbar::deskbar_anim::{
    DESKBAR_HIGHLIGHT_MS, apply_bounce_offset, launch_bounce_timeline, transparent_matching,
    unique_anim_key,
};
use renku_deskbar::icons::{DeskbarIcon, deskbar_icon_image};
use renku_kit::animation::{AnimColor, Motion, RenkuAnimateExt, ms};
use std::collections::HashMap;
use renku_deskbar::pinned::{PinnedSlot, RunningAppEntry};
use renku_deskbar::position::{
    DensityMetrics, DeskbarDensity, DeskbarPosition, ScreenRect, vertical_pin_tile_width,
};
use renku_deskbar::preview::{HoverTransition, PreviewAnchor, reconcile_anchor_with_pointer};
use renku_deskbar::replicants::{
    HORIZONTAL_TRAY_HEIGHT, VERTICAL_CLOCK_ROW_HEIGHT, VERTICAL_HEADER_HEIGHT,
    VERTICAL_STATUS_GAP_Y, VERTICAL_STATUS_PADDING_Y, clock_box_width_scaled,
    compute_tray_frame_horizontal, compute_tray_frame_vertical, vertical_status_tray_height,
};
use std::sync::Arc;
use std::time::Duration;

fn estimate_running_pill_width(name: &str, dm: DensityMetrics) -> f32 {
    let chars = name.chars().count().min(32) as f32;
    let text_w = chars * (dm.font_size * 0.62);
    // 18px horizontal padding + 2px border + icon + 6px gap + text width
    (20.0 + dm.pill_icon + 6.0 + text_w).clamp(64.0, dm.pill_max_w).ceil()
}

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

        // Adaptive event-driven sync task: ticks smoothly during animations,
        // live previews, and popover tracking, and sleeps 250ms when idle with
        // zero idle redraws and zero OS thread churn.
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

    #[cfg(test)]
    pub fn focus_handle_for_test(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    fn render_horizontal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (
            p,
            mm,
            pos,
            density,
            menu_open,
            bar_w,
            bar_h,
            replicant_metrics,
            show_date,
            show_seconds,
            date_text,
            time_text,
            ws_current,
            ws_count,
            pinned_items,
            running_items,
            drag_state,
        ) = self.model.update(cx, |st, _| {
            let p = st.palette();
            let mm = st.menu_metrics();
            let pos = st.settings.position;
            let density = st.settings.density;
            let menu_open = matches!(st.popover, PopoverMode::RenkuMenu { .. });
            let tray = st.tray;
            let bar_w = st.base_bar_rect.w;
            let bar_h = st.base_bar_rect.h;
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
            let ws_current = st.workspace_current;
            let ws_count = st.workspace_count;
            let pinned_items: Vec<(usize, PinnedSlot, Option<Arc<RenderImage>>, u64)> = st
                .pinned_slots
                .clone()
                .into_iter()
                .enumerate()
                .map(|(i, slot)| {
                    let ic = st.icon_for_team(
                        slot.custom_icon_team,
                        slot.custom_icon_gen,
                        &slot.app.path,
                        &slot.app.signature,
                    );
                    let bounce_gen = st
                        .launch_bounces
                        .generation_for(&slot.app.signature, &slot.app.path);
                    (i, slot, ic, bounce_gen)
                })
                .collect();
            let running_items: Vec<(usize, RunningAppEntry, Option<Arc<RenderImage>>)> = st
                .running_apps
                .clone()
                .into_iter()
                .enumerate()
                .map(|(i, app)| {
                    let ic = st.icon_for_team(
                        app.custom_icon_team,
                        app.custom_icon_gen,
                        &app.path,
                        &app.signature,
                    );
                    (i, app, ic)
                })
                .collect();
            let drag_state = st.pin_drag.clone();
            (
                p,
                mm,
                pos,
                density,
                menu_open,
                bar_w,
                bar_h,
                replicant_metrics,
                show_date,
                show_seconds,
                date_text,
                time_text,
                ws_current,
                ws_count,
                pinned_items,
                running_items,
                drag_state,
            )
        });

        let dm = density.metrics();
        let total_pins = pinned_items.len();
        let menu_btn_w = match density {
            DeskbarDensity::Compact => 96.0f32,
            DeskbarDensity::Standard => 104.0,
            DeskbarDensity::Large => 114.0,
        };
        let leaf_sz = match density {
            DeskbarDensity::Compact => 17u32,
            DeskbarDensity::Standard => 19,
            DeskbarDensity::Large => 21,
        };
        let tool_icon_sz = match density {
            DeskbarDensity::Compact => 14u32,
            DeskbarDensity::Standard => 16,
            DeskbarDensity::Large => 18,
        };
        let ws_visible = ws_count > 1;
        let ws_pill_w = 26.0f32;
        // Include left pad (8), menu button, gaps, Spotlight, MC, optional WS pill,
        // divider gap (4) + mx(4)+1px+mx(4) (9), and flex row gap (6).
        let left_cluster_w = 8.0
            + menu_btn_w
            + 4.0
            + dm.btn_size
            + 4.0
            + dm.btn_size
            + if ws_visible { 4.0 + ws_pill_w } else { 0.0 }
            + 4.0
            + 9.0
            + 6.0;

        let clock_w = clock_box_width_scaled(show_date, show_seconds, mm.item_font);
        let tray_frame =
            compute_tray_frame_horizontal(bar_w, bar_h, clock_w, replicant_metrics.content_w);
        let right_cluster_w =
            8.0 + clock_w + tray_frame.map_or(7.0, |tf| tf.w + 20.0) + 6.0;

        let pin_stride = dm.pin_tile_w + 4.0;
        let pins_total_w = (total_pins as f32) * pin_stride;
        let avail_running_w = (bar_w - left_cluster_w - right_cluster_w - pins_total_w - 18.0).max(0.0);
        let pill_widths: Vec<f32> = running_items
            .iter()
            .map(|(_, app, _)| estimate_running_pill_width(&app.name, dm))
            .collect();
        let all_pills_w: f32 = pill_widths.iter().sum::<f32>()
            + (running_items.len().saturating_sub(1) as f32) * 4.0;
        let visible_running_count = if all_pills_w <= avail_running_w {
            running_items.len()
        } else {
            let budget = (avail_running_w - 48.0 - 4.0).max(0.0);
            let mut used = 0.0f32;
            let mut count = 0usize;
            for &pw in &pill_widths {
                let extra = if count == 0 { pw } else { 4.0 + pw };
                if used + extra <= budget {
                    used += extra;
                    count += 1;
                } else {
                    break;
                }
            }
            count
        };

        let mut next_drop_targets = Vec::with_capacity(total_pins + visible_running_count);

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
                        st.update_pin_drag_move(
                            ev.position.x.into(),
                            ev.position.y.into(),
                            None,
                            cx,
                        );
                    });
                }
            })
            .on_mouse_up(MouseButton::Left, {
                let m = m_root.clone();
                move |_, _, cx| {
                    m.update(cx, |st, cx| st.finish_pin_drag(true, cx));
                }
            })
            .on_mouse_up_out(MouseButton::Left, {
                let m = m_root.clone();
                move |_, _, cx| {
                    m.update(cx, |st, cx| st.finish_pin_drag(false, cx));
                }
            })
            .on_key_down({
                let m = m_root.clone();
                move |ev: &KeyDownEvent, _, cx| {
                    if ev.keystroke.key.eq_ignore_ascii_case("escape") {
                        m.update(cx, |st, cx| {
                            if st.is_popover_open() {
                                let _ = st.hover_ctrl.dismiss();
                                st.hide_popover(cx);
                            }
                        });
                    }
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

        // LEFT: RenkuOS Leaf Menu + Spotlight + Mission Control + Workspace Pill
        let menu_btn_bg = if menu_open {
            p.btn_active_rgba
        } else {
            transparent_matching(p.btn_active_rgba)
        };
        let mut left_cluster = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .flex_shrink_0()
            .child(
                div()
                    .id("db-renku-menu-btn")
                    .cursor_pointer()
                    .w(px(menu_btn_w))
                    .h(px(dm.btn_size))
                    .px(px(9.0))
                    .rounded(px(6.0))
                    .bg(rgba(menu_btn_bg))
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
                                st.toggle_renku_menu(
                                    ScreenRect::new(8.0, 4.0, menu_btn_w, dm.btn_size),
                                    cx,
                                );
                            });
                        }
                    })
                    .child(
                        img(deskbar_icon_image(DeskbarIcon::RenkuLeaf, leaf_sz, p.text))
                            .w(px(leaf_sz as f32))
                            .h(px(leaf_sz as f32)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(dm.font_size + 0.5))
                            .whitespace_nowrap()
                            .child(div().text_color(rgb(p.text)).child("Renku"))
                            .child(div().text_color(rgb(0xFD5A01)).child("OS")),
                    )
                    .animate_bg(
                        "db-renku-menu-btn-bg",
                        AnimColor::rgba(menu_btn_bg),
                        Motion::ease_out(ms(DESKBAR_HIGHLIGHT_MS)),
                    ),
            )
            .child(
                div()
                    .id("db-spotlight-btn")
                    .cursor_pointer()
                    .w(px(dm.btn_size))
                    .h(px(dm.btn_size))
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
                        img(deskbar_icon_image(
                            DeskbarIcon::Spotlight,
                            tool_icon_sz,
                            p.text,
                        ))
                        .w(px(tool_icon_sz as f32))
                        .h(px(tool_icon_sz as f32)),
                    ),
            )
            .child(
                div()
                    .id("db-mc-btn")
                    .cursor_pointer()
                    .w(px(dm.btn_size))
                    .h(px(dm.btn_size))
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
                        img(deskbar_icon_image(
                            DeskbarIcon::MissionControl,
                            tool_icon_sz,
                            p.text,
                        ))
                        .w(px(tool_icon_sz as f32))
                        .h(px(tool_icon_sz as f32)),
                    ),
            );

        if ws_visible {
            let ws_label = format!("{}", ws_current + 1);
            left_cluster = left_cluster.child(
                div()
                    .id("db-ws-pill-h")
                    .cursor_pointer()
                    .w(px(ws_pill_w))
                    .h(px((dm.btn_size - 4.0).max(22.0)))
                    .rounded(px(5.0))
                    .bg(rgba(p.pill_bg_rgba))
                    .border_1()
                    .border_color(rgba(p.pill_border_rgba))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px((dm.font_size - 0.5).max(10.5)))
                    .text_color(rgb(p.text))
                    .on_mouse_down(MouseButton::Left, {
                        let m = self.model.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            m.update(cx, |st, cx| {
                                st.launch_shell_overlay(ShellApp::MissionControl, cx);
                            });
                        }
                    })
                    .on_scroll({
                        let m = self.model.clone();
                        move |ev: &ScrollEvent, _, cx| {
                            let dy = match ev.delta {
                                ScrollDelta::Lines(delta) => delta.y,
                                ScrollDelta::Pixels(delta) => f32::from(delta.y) / 24.0,
                            };
                            let step = if dy < -0.1 {
                                1
                            } else if dy > 0.1 {
                                -1
                            } else {
                                0
                            };
                            if step != 0 {
                                m.update(cx, |st, cx| st.switch_workspace_delta(step, cx));
                            }
                        }
                    })
                    .child(SharedString::from(ws_label)),
            );
        }

        left_cluster = left_cluster.child(
            div()
                .w(px(1.0))
                .h(px((dm.bar_h * 0.5).clamp(16.0, 26.0)))
                .mx(px(4.0))
                .bg(rgb(p.divider)),
        );

        // CENTER: Pinned Apps Strip + Divider + Unpinned Running App Pills (+ Overflow Pill)
        let mut center = div()
            .flex_1()
            .h_full()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .overflow_hidden();

        let pin_base_x = left_cluster_w;
        let tile_y = ((bar_h - dm.pin_tile_h) * 0.5).max(2.0);
        let bounce_tl = launch_bounce_timeline(pos, dm);
        let mut seen_pin_keys: HashMap<String, usize> = HashMap::with_capacity(total_pins);
        for (idx, slot, icon_opt, bounce_gen) in pinned_items {
            let app_key = SharedString::from(unique_anim_key(
                &mut seen_pin_keys,
                &slot.app.signature,
                &slot.app.path,
                &format!("pin:{idx}"),
            ));
            let tile_bg = if slot.active {
                p.btn_active_rgba
            } else {
                transparent_matching(p.btn_active_rgba)
            };
            let icon_x = pin_base_x + (idx as f32) * pin_stride;
            let anchor_rect = ScreenRect::new(icon_x, tile_y, dm.pin_tile_w, dm.pin_tile_h);
            next_drop_targets.push(AppDropTarget {
                rect_local: anchor_rect,
                path: slot.app.path.clone(),
                signature: slot.app.signature.clone(),
            });

            let is_drag_target = drag_state
                .as_ref()
                .is_some_and(|d| d.active && d.over_idx == idx);
            let slot_for_click = slot.clone();
            let slot_for_mclick = slot.clone();
            let slot_for_rclick = slot.clone();
            let slot_for_hover = slot.clone();

            let mut tile = div()
                .id((ElementId::from("db-pin-h"), app_key.clone()))
                .cursor_pointer()
                .relative()
                .w(px(dm.pin_tile_w))
                .h(px(dm.pin_tile_h))
                .rounded(px(7.0))
                .bg(rgba(tile_bg))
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
                                if st.settings.show_window_previews {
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
                                    if !st.is_same_preview_app(
                                        &slot_for_hover.app.signature,
                                        &slot_for_hover.app.path,
                                    ) {
                                        st.manual_preview_lock = false;
                                    }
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
                .on_mouse_move({
                    let m = self.model.clone();
                    move |ev: &MouseMoveEvent, _, cx| {
                        m.update(cx, |st, cx| {
                            st.update_pin_drag_move(
                                ev.position.x.into(),
                                ev.position.y.into(),
                                Some(idx),
                                cx,
                            );
                        });
                    }
                })
                .on_mouse_down(MouseButton::Left, {
                    let m = self.model.clone();
                    move |ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let sx: f32 = ev.position.x.into();
                        let sy: f32 = ev.position.y.into();
                        let resolved = reconcile_anchor_with_pointer(anchor_rect, sx, sy);
                        m.update(cx, |st, cx| {
                            let same_preview = st.is_same_preview_app(
                                &slot_for_click.app.signature,
                                &slot_for_click.app.path,
                            );
                            if st.is_popover_open() && !same_preview {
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
                                display_name: slot_for_click.app.display_name.clone(),
                                team_ids: slot_for_click.team_ids.clone(),
                                anchor_local: resolved,
                            });
                        });
                    }
                })
                .on_mouse_down(MouseButton::Middle, {
                    let m = self.model.clone();
                    move |_, _, cx| {
                        cx.stop_propagation();
                        m.update(cx, |st, cx| {
                            st.launch_new_window(
                                &slot_for_mclick.app.path,
                                &slot_for_mclick.app.signature,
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

            let icon_wrap = if let Some(ic) = icon_opt {
                div().child(
                    img(ImageSource::Render(ic))
                        .w(px(dm.pin_icon))
                        .h(px(dm.pin_icon)),
                )
            } else {
                div().child(render_app_fallback_badge(
                    &slot.app.display_name,
                    dm.pin_icon,
                ))
            };
            tile = tile.child(icon_wrap.with_keyframes(
                (ElementId::from("db-pin-bounce-h"), app_key.clone()),
                bounce_gen,
                bounce_tl.clone(),
                apply_bounce_offset,
            ));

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
                        .h(px(3.0))
                        .rounded(px(2.0))
                        .animated(
                            (ElementId::from("db-pin-ind-h"), app_key.clone()),
                            Motion::snappy(),
                        )
                        .width(indicator_w)
                        .bg(indicator_col),
                );
            }
            center = center.child(tile.animate_bg(
                (ElementId::from("db-pin-bg-h"), app_key),
                AnimColor::rgba(tile_bg),
                Motion::ease_out(ms(DESKBAR_HIGHLIGHT_MS)),
            ));
        }

        if !running_items.is_empty() {
            center = center.child(
                div()
                    .w(px(1.0))
                    .h(px((dm.bar_h * 0.5).clamp(16.0, 26.0)))
                    .mx(px(4.0))
                    .bg(rgb(p.divider)),
            );
            let mut cursor_x = pin_base_x + pins_total_w + 13.0;
            let pill_y = ((bar_h - dm.pill_h) * 0.5).max(2.0);
            let mut overflow_entries: Vec<RunningAppEntry> = Vec::new();

            let mut seen_run_keys: HashMap<String, usize> =
                HashMap::with_capacity(visible_running_count);
            for (pos_idx, (idx, app, icon_opt)) in running_items.into_iter().enumerate() {
                if pos_idx >= visible_running_count {
                    overflow_entries.push(app);
                    continue;
                }
                let fallback = match app.team_ids.first() {
                    Some(&tid) => format!("team:{tid}"),
                    None => format!("run:{idx}"),
                };
                let run_key = SharedString::from(unique_anim_key(
                    &mut seen_run_keys,
                    &app.signature,
                    &app.path,
                    &fallback,
                ));
                let pill_bg = if app.active {
                    p.btn_active_rgba
                } else {
                    p.pill_bg_rgba
                };
                let pill_border = if app.active {
                    rgb_alpha(HAIKU_GOLD_HEX, 0.92)
                } else {
                    p.pill_border_rgba
                };
                let pill_w = pill_widths[pos_idx];
                let anchor_rect = ScreenRect::new(cursor_x, pill_y, pill_w, dm.pill_h);
                cursor_x += pill_w + 4.0;
                next_drop_targets.push(AppDropTarget {
                    rect_local: anchor_rect,
                    path: app.path.clone(),
                    signature: app.signature.clone(),
                });

                let app_click = app.clone();
                let app_mclick = app.clone();
                let app_rclick = app.clone();
                let app_hover = app.clone();

                let mut pill = div()
                    .id((ElementId::from("db-run-h"), run_key.clone()))
                    .cursor_pointer()
                    .relative()
                    .w(px(pill_w))
                    .h(px(dm.pill_h))
                    .px(px(9.0))
                    .rounded(px(6.0))
                    .flex_shrink_0()
                    .bg(rgba(pill_bg))
                    .border_1()
                    .border_color(rgba(pill_border))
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
                                    if !st.is_same_preview_app(
                                        &app_hover.signature,
                                        &app_hover.path,
                                    ) {
                                        st.manual_preview_lock = false;
                                    }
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
                        move |ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            let resolved = reconcile_anchor_with_pointer(
                                anchor_rect,
                                f32::from(ev.position.x),
                                f32::from(ev.position.y),
                            );
                            m.update(cx, |st, cx| {
                                st.handle_app_click(
                                    PreviewAnchor {
                                        signature: app_click.signature.clone(),
                                        path: app_click.path.clone(),
                                        app_name: app_click.name.clone(),
                                        is_pinned: false,
                                        team_ids: app_click.team_ids.clone(),
                                        anchor_local: resolved,
                                    },
                                    cx,
                                );
                            });
                        }
                    })
                    .on_mouse_down(MouseButton::Middle, {
                        let m = self.model.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            m.update(cx, |st, cx| {
                                st.launch_new_window(&app_mclick.path, &app_mclick.signature, cx);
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
                            .w(px(dm.pill_icon))
                            .h(px(dm.pill_icon))
                            .flex_shrink_0(),
                    );
                }
                pill = pill.child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(dm.font_size))
                        .text_color(rgb(p.text))
                        .child(SharedString::from(app.name)),
                );
                center = center.child(
                    pill.animated(
                        (ElementId::from("db-run-h-anim"), run_key),
                        Motion::ease_out(ms(DESKBAR_HIGHLIGHT_MS)),
                    )
                    .bg(AnimColor::rgba(pill_bg))
                    .border_color(AnimColor::rgba(pill_border)),
                );
            }

            if !overflow_entries.is_empty() {
                let overflow_count = overflow_entries.len();
                let ov_anchor = ScreenRect::new(cursor_x, pill_y, 46.0, dm.pill_h);
                center = center.child(
                    div()
                        .id("db-run-overflow-h")
                        .cursor_pointer()
                        .h(px(dm.pill_h))
                        .px(px(9.0))
                        .rounded(px(6.0))
                        .bg(rgba(p.pill_bg_rgba))
                        .border_1()
                        .border_color(rgba(p.pill_border_rgba))
                        .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .text_size(px(dm.font_size))
                        .text_color(rgb(p.text))
                        .on_mouse_down(MouseButton::Left, {
                            let m = self.model.clone();
                            move |ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                let resolved = reconcile_anchor_with_pointer(
                                    ov_anchor,
                                    f32::from(ev.position.x),
                                    f32::from(ev.position.y),
                                );
                                let items = overflow_entries.clone();
                                m.update(cx, |st, cx| {
                                    st.open_overflow_popover(items, resolved, cx);
                                });
                            }
                        })
                        .child(SharedString::from(format!("+{overflow_count}"))),
                );
            }
        }

        // Synchronize drop targets without triggering an extra redraw
        self.model.update(cx, |st, _| {
            st.drop_targets = next_drop_targets;
        });

        // RIGHT: Native Haiku BShelf Replicant Tray ("Status") spacer + Divider + Clock/Date
        let mut right_tray = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .flex_shrink_0();

        let divider_h = (dm.bar_h * 0.5).clamp(16.0, 26.0);
        if let Some(tf) = tray_frame {
            right_tray = right_tray
                .child(div().w(px(1.0)).h(px(divider_h)).bg(rgb(p.divider)))
                .child(
                    div()
                        .id("db-replicant-slot-h")
                        .w(px(tf.w))
                        .h(px(HORIZONTAL_TRAY_HEIGHT.min((dm.bar_h - 4.0).max(18.0))))
                        .flex_shrink_0(),
                )
                .child(div().w(px(1.0)).h(px(divider_h)).bg(rgb(p.divider)));
        } else {
            right_tray = right_tray.child(div().w(px(1.0)).h(px(divider_h)).bg(rgb(p.divider)));
        }

        let clock_h = (dm.bar_h - 6.0).clamp(26.0, 46.0);
        let time_font = mm
            .item_font
            .max(dm.font_size + 0.5)
            .min((dm.bar_h * 0.36).floor().max(12.0));
        let date_font = mm
            .badge_font
            .max(dm.font_size - 2.0)
            .min((dm.bar_h * 0.28).floor().max(10.0));
        let clock_anchor = ScreenRect::new(
            (bar_w - 8.0 - clock_w).max(0.0),
            ((bar_h - clock_h) * 0.5).max(2.0),
            clock_w,
            clock_h,
        );
        let mut clock_box = div()
            .id("db-clock-btn")
            .cursor_pointer()
            .w(px(clock_w))
            .h(px(clock_h))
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
            .on_mouse_down(MouseButton::Right, {
                let m = self.model.clone();
                move |ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let resolved = reconcile_anchor_with_pointer(
                        clock_anchor,
                        f32::from(ev.position.x),
                        f32::from(ev.position.y),
                    );
                    m.update(cx, |st, cx| {
                        st.open_clock_context_menu(resolved, cx);
                    });
                }
            })
            .child(
                div()
                    .text_size(px(time_font))
                    .line_height(px(time_font + 2.0))
                    .text_color(rgb(p.text))
                    .whitespace_nowrap()
                    .child(SharedString::from(time_text)),
            );
        if show_date {
            clock_box = clock_box.child(
                div()
                    .text_size(px(date_font))
                    .line_height(px(date_font + 2.0))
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
            mm,
            pos,
            density,
            is_top_anchor,
            menu_open,
            bar_w,
            bar_h,
            replicant_metrics,
            show_date,
            date_text,
            time_text,
            ws_current,
            ws_count,
            vert_scroll,
            pinned_items,
            running_items,
            drag_state,
        ) = self.model.update(cx, |st, _| {
            let p = st.palette();
            let mm = st.menu_metrics();
            let pos = st.settings.position;
            let density = st.settings.density;
            let is_top_anchor = pos.is_top();
            let menu_open = matches!(st.popover, PopoverMode::RenkuMenu { .. });
            let tray = st.tray;
            let bar_w = st.base_bar_rect.w;
            let bar_h = st.base_bar_rect.h;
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
            let ws_current = st.workspace_current;
            let ws_count = st.workspace_count;
            let vert_scroll = st.vert_running_scroll;
            let pin_limit = if expanded { usize::MAX } else { 4 };
            let pinned_items: Vec<(usize, PinnedSlot, Option<Arc<RenderImage>>, u64)> = st
                .pinned_slots
                .clone()
                .into_iter()
                .take(pin_limit)
                .enumerate()
                .map(|(i, slot)| {
                    let ic = st.icon_for_team(
                        slot.custom_icon_team,
                        slot.custom_icon_gen,
                        &slot.app.path,
                        &slot.app.signature,
                    );
                    let bounce_gen = st
                        .launch_bounces
                        .generation_for(&slot.app.signature, &slot.app.path);
                    (i, slot, ic, bounce_gen)
                })
                .collect();
            let running_items: Vec<(usize, RunningAppEntry, Option<Arc<RenderImage>>)> = if expanded
            {
                st.running_apps
                    .clone()
                    .into_iter()
                    .enumerate()
                    .map(|(i, app)| {
                        let ic = st.icon_for_team(
                        app.custom_icon_team,
                        app.custom_icon_gen,
                        &app.path,
                        &app.signature,
                    );
                        (i, app, ic)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let drag_state = st.pin_drag.clone();
            (
                p,
                mm,
                pos,
                density,
                is_top_anchor,
                menu_open,
                bar_w,
                bar_h,
                replicant_metrics,
                show_date,
                date_text,
                time_text,
                ws_current,
                ws_count,
                vert_scroll,
                pinned_items,
                running_items,
                drag_state,
            )
        });

        let dm = density.metrics();
        let total_pins = pinned_items.len();
        let ws_visible = ws_count > 1;
        let hdr_btn_sz = if ws_visible { 22.0f32 } else { 26.0 };

        let menu_anchor_y = if is_top_anchor {
            8.0
        } else {
            (bar_h - 44.0).max(8.0)
        };
        let mut hdr_tools = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .child(
                div()
                    .id("db-v-spot-btn")
                    .cursor_pointer()
                    .w(px(hdr_btn_sz))
                    .h(px(hdr_btn_sz))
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
                    .w(px(hdr_btn_sz))
                    .h(px(hdr_btn_sz))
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
            );

        if ws_visible {
            hdr_tools = hdr_tools.child(
                div()
                    .id("db-ws-pill-v")
                    .cursor_pointer()
                    .w(px(20.0))
                    .h(px(20.0))
                    .rounded(px(4.0))
                    .bg(rgba(p.pill_bg_rgba))
                    .border_1()
                    .border_color(rgba(p.pill_border_rgba))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(mm.badge_font.min(13.0)))
                    .text_color(rgb(p.text))
                    .on_mouse_down(MouseButton::Left, {
                        let m = self.model.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            m.update(cx, |st, cx| {
                                st.launch_shell_overlay(ShellApp::MissionControl, cx);
                            });
                        }
                    })
                    .on_scroll({
                        let m = self.model.clone();
                        move |ev: &ScrollEvent, _, cx| {
                            let dy = match ev.delta {
                                ScrollDelta::Lines(delta) => delta.y,
                                ScrollDelta::Pixels(delta) => f32::from(delta.y) / 24.0,
                            };
                            let step = if dy < -0.1 {
                                1
                            } else if dy > 0.1 {
                                -1
                            } else {
                                0
                            };
                            if step != 0 {
                                m.update(cx, |st, cx| st.switch_workspace_delta(step, cx));
                            }
                        }
                    })
                    .child(SharedString::from(format!("{}", ws_current + 1))),
            );
        }

        let v_menu_bg = if menu_open {
            p.btn_active_rgba
        } else {
            transparent_matching(p.btn_active_rgba)
        };
        let header = div()
            .w_full()
            .h(px(VERTICAL_HEADER_HEIGHT))
            .px(px(6.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .id("db-v-menu-btn")
                    .cursor_pointer()
                    .h(px(30.0))
                    .px(px(6.0))
                    .rounded(px(6.0))
                    .bg(rgba(v_menu_bg))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .on_mouse_down(MouseButton::Left, {
                        let m = self.model.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            m.update(cx, |st, cx| {
                                st.toggle_renku_menu(
                                    ScreenRect::new(8.0, menu_anchor_y, bar_w - 16.0, 32.0),
                                    cx,
                                );
                            });
                        }
                    })
                    .child(
                        img(deskbar_icon_image(DeskbarIcon::RenkuLeaf, 17, p.text))
                            .w(px(17.0))
                            .h(px(17.0)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(mm.item_font.min(15.0)))
                            .whitespace_nowrap()
                            .child(div().text_color(rgb(p.text)).child("Renku"))
                            .child(div().text_color(rgb(0xFD5A01)).child("OS")),
                    )
                    .animate_bg(
                        "db-v-menu-btn-bg",
                        AnimColor::rgba(v_menu_bg),
                        Motion::ease_out(ms(DESKBAR_HIGHLIGHT_MS)),
                    ),
            )
            .child(hdr_tools);

        // Native Haiku BShelf Replicant Tray ("Status") slot + Clock/Date strip
        let tray_frame_v =
            compute_tray_frame_vertical(bar_w, bar_h, pos, replicant_metrics.content_h);
        let status_tray_h =
            vertical_status_tray_height(tray_frame_v.map_or(0.0, |tf| tf.h));
        let clock_row_y = if is_top_anchor {
            VERTICAL_HEADER_HEIGHT + status_tray_h - VERTICAL_CLOCK_ROW_HEIGHT - VERTICAL_STATUS_PADDING_Y
        } else {
            (bar_h - VERTICAL_HEADER_HEIGHT - VERTICAL_CLOCK_ROW_HEIGHT - VERTICAL_STATUS_PADDING_Y)
                .max(8.0)
        };
        let clock_anchor_v =
            ScreenRect::new(10.0, clock_row_y, (bar_w - 20.0).max(60.0), VERTICAL_CLOCK_ROW_HEIGHT);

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
            .on_mouse_down(MouseButton::Right, {
                let m = self.model.clone();
                move |ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let resolved = reconcile_anchor_with_pointer(
                        clock_anchor_v,
                        f32::from(ev.position.x),
                        f32::from(ev.position.y),
                    );
                    m.update(cx, |st, cx| {
                        st.open_clock_context_menu(resolved, cx);
                    });
                }
            })
            .child(
                div()
                    .text_size(px(mm.item_font.min(16.0)))
                    .text_color(rgb(p.text))
                    .whitespace_nowrap()
                    .child(SharedString::from(time_text)),
            );
        if show_date {
            clock_row = clock_row.child(
                div()
                    .text_size(px(mm.badge_font.min(14.0)))
                    .text_color(rgb(p.subtext))
                    .whitespace_nowrap()
                    .child(SharedString::from(date_text)),
            );
        }
        status_tray = status_tray.child(clock_row);

        // Pinned Apps 4-column grid inside the vertical rail
        let v_tile_w = vertical_pin_tile_width(bar_w);
        let v_tile_h = dm.pin_tile_h + 2.0;
        let v_pin_icon = dm.pin_icon.min(v_tile_w - 8.0).max(18.0);
        let pin_rows = total_pins.div_ceil(4).max(1) as f32;
        let pin_grid_h = pin_rows * v_tile_h + (pin_rows - 1.0) * 4.0 + 16.0;
        let pin_base_y = if is_top_anchor {
            VERTICAL_HEADER_HEIGHT + status_tray_h + 8.0
        } else {
            (bar_h - VERTICAL_HEADER_HEIGHT - status_tray_h - pin_grid_h + 8.0).max(8.0)
        };

        let mut next_drop_targets = Vec::with_capacity(total_pins + running_items.len());
        let mut pin_grid = div()
            .w_full()
            .px(px(8.0))
            .py(px(8.0))
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(4.0));

        let bounce_tl = launch_bounce_timeline(pos, dm);
        let mut seen_pin_keys: HashMap<String, usize> = HashMap::with_capacity(total_pins);
        for (idx, slot, icon_opt, bounce_gen) in pinned_items {
            let app_key = SharedString::from(unique_anim_key(
                &mut seen_pin_keys,
                &slot.app.signature,
                &slot.app.path,
                &format!("pin:{idx}"),
            ));
            let tile_bg = if slot.active {
                p.btn_active_rgba
            } else {
                transparent_matching(p.btn_active_rgba)
            };
            let row = idx / 4;
            let col = idx % 4;
            let tile_x = 8.0 + (col as f32) * (v_tile_w + 4.0);
            let tile_y = pin_base_y + (row as f32) * (v_tile_h + 4.0);
            let tile_rect = ScreenRect::new(tile_x, tile_y, v_tile_w, v_tile_h);
            let anchor_rect = ScreenRect::new(8.0, tile_y, bar_w - 16.0, v_tile_h);
            next_drop_targets.push(AppDropTarget {
                rect_local: tile_rect,
                path: slot.app.path.clone(),
                signature: slot.app.signature.clone(),
            });

            let is_drag_target = drag_state
                .as_ref()
                .is_some_and(|d| d.active && d.over_idx == idx);
            let slot_click = slot.clone();
            let slot_mclick = slot.clone();
            let slot_rclick = slot.clone();
            let slot_hover = slot.clone();

            let mut tile = div()
                .id((ElementId::from("db-pin-v"), app_key.clone()))
                .cursor_pointer()
                .relative()
                .w(px(v_tile_w))
                .h(px(v_tile_h))
                .rounded(px(7.0))
                .bg(rgba(tile_bg))
                .when(is_drag_target, |d| {
                    d.border_1().border_color(rgb(HAIKU_GOLD_HEX))
                })
                .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                .flex()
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
                            if *hovering && st.settings.show_window_previews {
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
                                if !st.is_same_preview_app(
                                    &slot_hover.app.signature,
                                    &slot_hover.app.path,
                                ) {
                                    st.manual_preview_lock = false;
                                }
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
                .on_mouse_move({
                    let m = self.model.clone();
                    move |ev: &MouseMoveEvent, _, cx| {
                        m.update(cx, |st, cx| {
                            st.update_pin_drag_move(
                                ev.position.x.into(),
                                ev.position.y.into(),
                                Some(idx),
                                cx,
                            );
                        });
                    }
                })
                .on_mouse_down(MouseButton::Left, {
                    let m = self.model.clone();
                    move |ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let sx: f32 = ev.position.x.into();
                        let sy: f32 = ev.position.y.into();
                        let resolved = reconcile_anchor_with_pointer(anchor_rect, sx, sy);
                        m.update(cx, |st, cx| {
                            let same_preview = st.is_same_preview_app(
                                &slot_click.app.signature,
                                &slot_click.app.path,
                            );
                            if st.is_popover_open() && !same_preview {
                                let _ = st.hover_ctrl.dismiss();
                                st.hide_popover(cx);
                            }
                            st.pin_drag = Some(PinDragState {
                                start_x: sx,
                                start_y: sy,
                                active: false,
                                over_idx: idx,
                                path: slot_click.app.path.clone(),
                                signature: slot_click.app.signature.clone(),
                                display_name: slot_click.app.display_name.clone(),
                                team_ids: slot_click.team_ids.clone(),
                                anchor_local: resolved,
                            });
                        });
                    }
                })
                .on_mouse_down(MouseButton::Middle, {
                    let m = self.model.clone();
                    move |_, _, cx| {
                        cx.stop_propagation();
                        m.update(cx, |st, cx| {
                            st.launch_new_window(
                                &slot_mclick.app.path,
                                &slot_mclick.app.signature,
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

            let icon_wrap = if let Some(ic) = icon_opt {
                div().child(
                    img(ImageSource::Render(ic))
                        .w(px(v_pin_icon))
                        .h(px(v_pin_icon)),
                )
            } else {
                div().child(render_app_fallback_badge(
                    &slot.app.display_name,
                    v_pin_icon,
                ))
            };
            tile = tile.child(icon_wrap.with_keyframes(
                (ElementId::from("db-pin-bounce-v"), app_key.clone()),
                bounce_gen,
                bounce_tl.clone(),
                apply_bounce_offset,
            ));
            if slot.running {
                let col = if slot.active {
                    HAIKU_GOLD_HEX
                } else {
                    RENKU_BLUE_HEX
                };
                let ind_w = if slot.active { 14.0 } else { 7.0 };
                tile = tile.child(
                    div()
                        .absolute()
                        .bottom(px(2.0))
                        .h(px(3.0))
                        .rounded(px(2.0))
                        .animated(
                            (ElementId::from("db-pin-ind-v"), app_key.clone()),
                            Motion::snappy(),
                        )
                        .width(ind_w)
                        .bg(col),
                );
            }
            pin_grid = pin_grid.child(tile.animate_bg(
                (ElementId::from("db-pin-bg-v"), app_key),
                AnimColor::rgba(tile_bg),
                Motion::ease_out(ms(DESKBAR_HIGHLIGHT_MS)),
            ));
        }

        let total_running = running_items.len();
        let has_running = total_running > 0;
        let run_base_y = if is_top_anchor {
            VERTICAL_HEADER_HEIGHT + status_tray_h + pin_grid_h + 5.0
        } else {
            8.0
        };
        let avail_run_h = (bar_h - VERTICAL_HEADER_HEIGHT - status_tray_h - pin_grid_h - 10.0)
            .max(dm.pill_h);
        let row_stride = dm.pill_h + 3.0;
        let mut max_visible_rows = ((avail_run_h + 3.0) / row_stride).floor().max(1.0) as usize;
        if total_running > max_visible_rows {
            // Reserve 18px for the "1-N / M" scroll indicator so it is never clipped (M-1).
            let with_footer_h = (avail_run_h - 18.0).max(dm.pill_h);
            max_visible_rows = ((with_footer_h + 3.0) / row_stride).floor().max(1.0) as usize;
        }
        let max_scroll = total_running.saturating_sub(max_visible_rows);
        let clamped_scroll = vert_scroll.min(max_scroll);

        let mut running_col = div()
            .id("db-run-col-v")
            .flex_1()
            .w_full()
            .px(px(6.0))
            .py(px(4.0))
            .flex()
            .flex_col()
            .gap(px(3.0))
            .overflow_hidden()
            .on_scroll({
                let m = self.model.clone();
                move |ev: &ScrollEvent, _, cx| {
                    if max_scroll == 0 {
                        return;
                    }
                    let dy = match ev.delta {
                        ScrollDelta::Lines(delta) => delta.y,
                        ScrollDelta::Pixels(delta) => f32::from(delta.y) / 24.0,
                    };
                    m.update(cx, |st, cx| {
                        let cur = st.vert_running_scroll.min(max_scroll);
                        let next = if dy < -0.1 {
                            (cur + 1).min(max_scroll)
                        } else if dy > 0.1 {
                            cur.saturating_sub(1)
                        } else {
                            cur
                        };
                        if next != cur {
                            st.vert_running_scroll = next;
                            cx.notify();
                        }
                    });
                }
            });

        let mut seen_run_keys: HashMap<String, usize> = HashMap::with_capacity(max_visible_rows);
        for (vis_idx, (idx, app, icon_opt)) in running_items
            .into_iter()
            .skip(clamped_scroll)
            .take(max_visible_rows)
            .enumerate()
        {
            let fallback = match app.team_ids.first() {
                Some(&tid) => format!("team:{tid}"),
                None => format!("run:{idx}"),
            };
            let run_key = SharedString::from(unique_anim_key(
                &mut seen_run_keys,
                &app.signature,
                &app.path,
                &fallback,
            ));
            let row_bg = if app.active {
                p.btn_active_rgba
            } else {
                p.pill_bg_rgba
            };
            let row_border = if app.active {
                rgb_alpha(HAIKU_GOLD_HEX, 0.90)
            } else {
                p.pill_border_rgba
            };
            let anchor_rect = ScreenRect::new(
                6.0,
                run_base_y + (vis_idx as f32) * row_stride,
                bar_w - 12.0,
                dm.pill_h,
            );
            next_drop_targets.push(AppDropTarget {
                rect_local: anchor_rect,
                path: app.path.clone(),
                signature: app.signature.clone(),
            });

            let app_click = app.clone();
            let app_mclick = app.clone();
            let app_rclick = app.clone();
            let app_hover = app.clone();

            let mut row = div()
                .id((ElementId::from("db-run-v"), run_key.clone()))
                .cursor_pointer()
                .w_full()
                .h(px(dm.pill_h))
                .px(px(8.0))
                .rounded(px(5.0))
                .bg(rgba(row_bg))
                .border_1()
                .border_color(rgba(row_border))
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
                                if !st.is_same_preview_app(
                                    &app_hover.signature,
                                    &app_hover.path,
                                ) {
                                    st.manual_preview_lock = false;
                                }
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
                    move |ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let resolved = reconcile_anchor_with_pointer(
                            anchor_rect,
                            f32::from(ev.position.x),
                            f32::from(ev.position.y),
                        );
                        m.update(cx, |st, cx| {
                            st.handle_app_click(
                                PreviewAnchor {
                                    signature: app_click.signature.clone(),
                                    path: app_click.path.clone(),
                                    app_name: app_click.name.clone(),
                                    is_pinned: false,
                                    team_ids: app_click.team_ids.clone(),
                                    anchor_local: resolved,
                                },
                                cx,
                            );
                        });
                    }
                })
                .on_mouse_down(MouseButton::Middle, {
                    let m = self.model.clone();
                    move |_, _, cx| {
                        cx.stop_propagation();
                        m.update(cx, |st, cx| {
                            st.launch_new_window(&app_mclick.path, &app_mclick.signature, cx);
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
                        .w(px(dm.pill_icon.min(18.0)))
                        .h(px(dm.pill_icon.min(18.0)))
                        .flex_shrink_0(),
                );
            }
            row = row.child(
                div()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(dm.font_size))
                    .text_color(rgb(p.text))
                    .child(SharedString::from(app.name)),
            );
            running_col = running_col.child(
                row.animated(
                    (ElementId::from("db-run-v-anim"), run_key),
                    Motion::ease_out(ms(DESKBAR_HIGHLIGHT_MS)),
                )
                .bg(AnimColor::rgba(row_bg))
                .border_color(AnimColor::rgba(row_border)),
            );
        }

        if max_scroll > 0 {
            let shown_end = (clamped_scroll + max_visible_rows).min(total_running);
            running_col = running_col.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(mm.badge_font.min(13.0)))
                    .text_color(rgb(p.subtext))
                    .child(SharedString::from(format!(
                        "{}–{} / {}",
                        clamped_scroll + 1,
                        shown_end,
                        total_running
                    ))),
            );
        }

        self.model.update(cx, |st, _| {
            st.drop_targets = next_drop_targets;
            if st.vert_running_scroll > max_scroll {
                st.vert_running_scroll = max_scroll;
            }
        });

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
            .on_mouse_move({
                let m = self.model.clone();
                move |ev: &MouseMoveEvent, _, cx| {
                    m.update(cx, |st, cx| {
                        st.update_pin_drag_move(
                            ev.position.x.into(),
                            ev.position.y.into(),
                            None,
                            cx,
                        );
                    });
                }
            })
            .on_mouse_up(MouseButton::Left, {
                let m = self.model.clone();
                move |_, _, cx| {
                    m.update(cx, |st, cx| st.finish_pin_drag(true, cx));
                }
            })
            .on_mouse_up_out(MouseButton::Left, {
                let m = self.model.clone();
                move |_, _, cx| {
                    m.update(cx, |st, cx| st.finish_pin_drag(false, cx));
                }
            })
            .on_key_down({
                let m = self.model.clone();
                move |ev: &KeyDownEvent, _, cx| {
                    if ev.keystroke.key.eq_ignore_ascii_case("escape") {
                        m.update(cx, |st, cx| {
                            if st.is_popover_open() {
                                let _ = st.hover_ctrl.dismiss();
                                st.hide_popover(cx);
                            }
                        });
                    }
                }
            })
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
