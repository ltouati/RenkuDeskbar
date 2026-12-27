// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Reusable floating GPUI Popover surface (`Window 1`) hosting Concept C
//! live roll-over window previews, the RenkuOS App Menu, and app context menus.

use crate::model::DeskbarModel;
use crate::types::{
    ContextMenuTarget, HAIKU_GOLD_HEX, MENU_PANE_WIDTH, MenuPaneLabels, Palette, PopoverMode,
    PreparedMenuPane, PreviewContent, RENKU_BLUE_HEX, RUBY_BADGE_HEX, rgb_alpha,
};
use gpui::prelude::FluentBuilder;
use gpui::{
    App, Context, Entity, FocusHandle, ImageSource, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, Render, RenderImage, ScrollDelta, ScrollEvent, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, img, px, rgb, rgba,
};
use renku_deskbar::bridge;
use renku_deskbar::icons::{DeskbarIcon, deskbar_icon_image};
use renku_deskbar::menu::{MENU_SLIDE_DURATION_SECS, MenuSection, eval_menu_slide};
use renku_deskbar::pinned::PinnedApp;
use renku_deskbar::position::{DeskbarPosition, ScreenRect};
use renku_deskbar::preview::{
    PREVIEW_CARD_GAP, PREVIEW_CARD_H, PREVIEW_CARD_W, PREVIEW_PADDING, truncate_title,
};
use std::sync::Arc;

pub struct PopoverView {
    model: Entity<DeskbarModel>,
    focus_handle: FocusHandle,
    _sub: Subscription,
}

impl PopoverView {
    pub fn new(model: Entity<DeskbarModel>, cx: &mut Context<Self>) -> Self {
        let _sub = cx.observe(&model, |_, _, cx| cx.notify());
        Self {
            model,
            focus_handle: cx.focus_handle(),
            _sub,
        }
    }

    fn render_window_preview(
        &self,
        content: PreviewContent,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let (p, tr_new, tr_pin_label, tr_empty) = {
            let st = self.model.read(cx);
            let pin_label = if content.anchor.is_pinned {
                st.catalog.tr("Unpin").to_string()
            } else {
                st.catalog.tr("Pin to Deskbar").to_string()
            };
            (
                st.palette(),
                st.catalog.tr("New Window").to_string(),
                pin_label,
                st.catalog.tr("No open windows").to_string(),
            )
        };

        let mut cards_row = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(PREVIEW_CARD_GAP));

        if content.windows.is_empty() {
            cards_row = cards_row.child(
                div()
                    .py(px(10.0))
                    .text_size(px(12.0))
                    .text_color(rgb(p.subtext))
                    .child(SharedString::from(tr_empty)),
            );
        } else {
            for (idx, wcard) in content.windows.iter().enumerate() {
                let tok = wcard.info.token;
                let ws_mask = wcard.info.workspaces;
                let is_active = wcard.info.is_active;
                let tab_bg = if is_active {
                    HAIKU_GOLD_HEX
                } else {
                    p.card_tab_inactive_bg
                };
                let tab_fg = if is_active {
                    0x12161C
                } else {
                    p.card_tab_inactive_fg
                };
                let title = truncate_title(
                    if wcard.info.title.trim().is_empty() {
                        &content.anchor.app_name
                    } else {
                        &wcard.info.title
                    },
                    25,
                );

                let thumb_body: gpui::AnyElement = if let Some(img_ref) = wcard.thumbnail.clone() {
                    img(ImageSource::Render(img_ref))
                        .w_full()
                        .h_full()
                        .into_any_element()
                } else {
                    div()
                        .w_full()
                        .h_full()
                        .bg(rgb(p.card_bg))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.0))
                        .text_color(rgb(p.subtext))
                        .child(SharedString::from(title.clone()))
                        .into_any_element()
                };

                let card = div()
                    .id(("db-prev-card", idx))
                    .cursor_pointer()
                    .w(px(PREVIEW_CARD_W))
                    .h(px(PREVIEW_CARD_H))
                    .rounded(px(7.0))
                    .bg(rgb(p.card_bg))
                    .border_1()
                    .border_color(rgb(if is_active {
                        HAIKU_GOLD_HEX
                    } else {
                        p.card_border
                    }))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, {
                        let m = self.model.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            bridge::focus_window(tok, ws_mask);
                            m.update(cx, |s, cx| {
                                let _ = s.hover_ctrl.dismiss();
                                s.hide_popover(cx);
                            });
                        }
                    })
                    .child(
                        div()
                            .w_full()
                            .h(px(24.0))
                            .px(px(8.0))
                            .bg(rgb(tab_bg))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(11.5))
                                    .text_color(rgb(tab_fg))
                                    .child(SharedString::from(title)),
                            )
                            .child(
                                div()
                                    .id(("db-prev-close", idx))
                                    .cursor_pointer()
                                    .w(px(16.0))
                                    .h(px(16.0))
                                    .rounded(px(4.0))
                                    .hover(|s| s.bg(rgba(rgb_alpha(RUBY_BADGE_HEX, 0.85))))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .on_mouse_down(MouseButton::Left, {
                                        let m = self.model.clone();
                                        move |_, _, cx| {
                                            cx.stop_propagation();
                                            m.update(cx, |s, cx| {
                                                s.close_preview_window_card(tok, cx);
                                            });
                                        }
                                    })
                                    .child(
                                        img(deskbar_icon_image(DeskbarIcon::Close, 10, tab_fg))
                                            .w(px(10.0))
                                            .h(px(10.0)),
                                    ),
                            ),
                    )
                    .child(div().flex_1().w_full().overflow_hidden().child(thumb_body));

                cards_row = cards_row.child(card);
            }
        }

        let anchor_new = content.anchor.clone();
        let anchor_pin = content.anchor.clone();
        let footer = div()
            .w_full()
            .pt(px(8.0))
            .mt(px(4.0))
            .border_t_1()
            .border_color(rgb(p.footer_sep))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(14.0))
            .child(
                div()
                    .id("db-prev-new-win")
                    .cursor_pointer()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .text_size(px(12.0))
                    .text_color(rgb(p.text))
                    .on_mouse_down(MouseButton::Left, {
                        let m = self.model.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            if !anchor_new.path.is_empty() {
                                let _ = bridge::launch_path(&anchor_new.path);
                            } else if !anchor_new.signature.is_empty() {
                                let _ = bridge::launch_signature(&anchor_new.signature);
                            }
                            m.update(cx, |s, cx| {
                                let _ = s.hover_ctrl.dismiss();
                                s.hide_popover(cx);
                            });
                        }
                    })
                    .child(SharedString::from(tr_new)),
            )
            .child(div().w(px(3.0)).h(px(3.0)).rounded(px(2.0)).bg(rgb(p.subtext)))
            .child(
                div()
                    .id("db-prev-toggle-pin")
                    .cursor_pointer()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .text_size(px(12.0))
                    .text_color(rgb(p.text))
                    .on_mouse_down(MouseButton::Left, {
                        let m = self.model.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            m.update(cx, |s, cx| {
                                if anchor_pin.is_pinned {
                                    s.pinned_store
                                        .unpin(&anchor_pin.signature, &anchor_pin.path);
                                } else {
                                    s.pinned_store.pin(PinnedApp {
                                        signature: anchor_pin.signature.clone(),
                                        path: anchor_pin.path.clone(),
                                        display_name: anchor_pin.app_name.clone(),
                                    });
                                }
                                s.commit_pin_mutation(true, cx);
                            });
                        }
                    })
                    .child(SharedString::from(tr_pin_label)),
            );

        div()
            .id("db-preview-popover")
            .size_full()
            .p(px(PREVIEW_PADDING))
            .bg(rgb(p.popover_bg))
            .border_1()
            .border_color(rgb(p.popover_border))
            .flex()
            .flex_col()
            .justify_between()
            .on_hover({
                let m = self.model.clone();
                move |hovering: &bool, _, cx| {
                    m.update(cx, |s, _| s.hover_ctrl.on_popover_hover(*hovering));
                }
            })
            .child(cards_row)
            .child(footer)
            .into_any_element()
    }

    fn build_menu_pane(
        &self,
        pane: &PreparedMenuPane,
        section: MenuSection,
        pane_tag: usize,
        interactive: bool,
        p: Palette,
        labels: &MenuPaneLabels,
    ) -> gpui::AnyElement {
        let mut pane_col = div()
            .flex_1()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden();

        if let Some(title) = &pane.folder_title {
            let mut back_row = div()
                .id(("db-menu-back", pane_tag))
                .w_full()
                .h(px(28.0))
                .px(px(6.0))
                .rounded(px(5.0))
                .bg(rgba(p.pill_bg_rgba))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(
                    img(deskbar_icon_image(DeskbarIcon::ChevronLeft, 14, p.text))
                        .w(px(14.0))
                        .h(px(14.0))
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(12.5))
                        .text_color(rgb(p.text))
                        .child(SharedString::from(title.clone())),
                )
                .child(
                    div()
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(rgba(p.btn_hover_rgba))
                        .text_size(px(10.0))
                        .text_color(rgb(p.subtext))
                        .flex_shrink_0()
                        .child(SharedString::from(pane.total_entries.to_string())),
                );

            if interactive {
                let m_back = self.model.clone();
                back_row = back_row
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        m_back.update(cx, |s, cx| {
                            s.close_menu_folder(section, cx);
                        });
                    });
            }

            pane_col = pane_col.child(
                div()
                    .w_full()
                    .pb(px(4.0))
                    .mb(px(4.0))
                    .border_b_1()
                    .border_color(rgb(p.footer_sep))
                    .flex_shrink_0()
                    .child(back_row),
            );
        }

        let mut list_col = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .overflow_hidden();

        if pane.rows.is_empty() {
            list_col = list_col.child(
                div()
                    .flex_1()
                    .w_full()
                    .py(px(24.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(rgb(p.subtext))
                    .child(SharedString::from(labels.empty_folder.clone())),
            );
        } else {
            for (idx, entry) in pane.rows.iter().enumerate() {
                let row_id = pane_tag * 1000 + idx;
                let mut row = div()
                    .id(("db-menu-entry", row_id))
                    .w_full()
                    .h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(5.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0));

                if entry.is_folder {
                    if interactive {
                        let folder_name = entry.name.clone();
                        let m = self.model.clone();
                        row = row
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                m.update(cx, |s, cx| {
                                    s.open_menu_folder(section, folder_name.clone(), None, cx);
                                });
                            });
                    }
                    let folder_icon = if let Some(ic) = &entry.icon {
                        img(ImageSource::Render(ic.clone()))
                            .w(px(18.0))
                            .h(px(18.0))
                            .flex_shrink_0()
                    } else {
                        img(deskbar_icon_image(DeskbarIcon::Folder, 18, HAIKU_GOLD_HEX))
                            .w(px(18.0))
                            .h(px(18.0))
                            .flex_shrink_0()
                    };
                    row = row
                        .child(folder_icon)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(12.0))
                                .text_color(rgb(p.text))
                                .child(SharedString::from(entry.name.clone())),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.0))
                                .flex_shrink_0()
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(rgb(p.subtext))
                                        .child(SharedString::from(entry.child_count.to_string())),
                                )
                                .child(
                                    img(deskbar_icon_image(
                                        DeskbarIcon::ChevronRight,
                                        12,
                                        p.subtext,
                                    ))
                                    .w(px(12.0))
                                    .h(px(12.0)),
                                ),
                        );
                } else {
                    if interactive {
                        let path = entry.path.clone();
                        let m = self.model.clone();
                        row = row
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                let _ = bridge::launch_path(&path);
                                m.update(cx, |s, cx| s.hide_popover(cx));
                            });
                    }
                    if let Some(ic) = &entry.icon {
                        row = row.child(
                            img(ImageSource::Render(ic.clone()))
                                .w(px(18.0))
                                .h(px(18.0))
                                .flex_shrink_0(),
                        );
                    }
                    let is_pinned = entry.is_pinned;
                    let mut pin_btn = div()
                        .id(("db-menu-pin", row_id))
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .bg(rgba(if is_pinned {
                            rgb_alpha(RENKU_BLUE_HEX, 0.16)
                        } else {
                            0x0000_0000
                        }))
                        .text_size(px(10.0))
                        .text_color(rgb(if is_pinned {
                            RENKU_BLUE_HEX
                        } else {
                            p.subtext
                        }))
                        .flex_shrink_0()
                        .child(SharedString::from(if is_pinned {
                            labels.unpin_short.clone()
                        } else {
                            labels.pin_short.clone()
                        }));

                    if interactive {
                        let path_pin = entry.path.clone();
                        let name_pin = entry.name.clone();
                        let m_pin = self.model.clone();
                        pin_btn = pin_btn
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(p.btn_active_rgba)))
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                let (sig, nm) = bridge::inspect_app_path(&path_pin)
                                    .unwrap_or_else(|| (String::new(), name_pin.clone()));
                                m_pin.update(cx, |s, cx| {
                                    if is_pinned {
                                        if !s.pinned_store.unpin(&sig, &path_pin) {
                                            // Match by name if overlay symlink pointed elsewhere
                                            if let Some(found) = s
                                                .pinned_store
                                                .apps()
                                                .iter()
                                                .find(|a| a.display_name.eq_ignore_ascii_case(&name_pin))
                                                .cloned()
                                            {
                                                s.pinned_store.unpin(&found.signature, &found.path);
                                            }
                                        }
                                    } else {
                                        s.pinned_store.pin(PinnedApp {
                                            signature: sig,
                                            path: path_pin.clone(),
                                            display_name: nm,
                                        });
                                    }
                                    s.commit_pin_mutation(false, cx);
                                });
                            });
                    }

                    row = row
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(12.0))
                                .text_color(rgb(p.text))
                                .child(SharedString::from(entry.name.clone())),
                        )
                        .child(pin_btn);
                }

                list_col = list_col.child(row);
            }
        }

        let max_scroll = pane.max_scroll;
        let mut scroll_wrap = div()
            .id(("db-menu-scroll-body", pane_tag))
            .flex_1()
            .w_full()
            .flex()
            .flex_row()
            .gap(px(4.0))
            .overflow_hidden()
            .child(list_col);

        if interactive {
            let m = self.model.clone();
            scroll_wrap = scroll_wrap.on_scroll(move |ev: &ScrollEvent, _, cx| {
                let dy = match ev.delta {
                    ScrollDelta::Lines(delta) => delta.y,
                    ScrollDelta::Pixels(delta) => f32::from(delta.y) / 24.0,
                };
                m.update(cx, |s, cx| {
                    let cur = s.menu_nav.scroll_offset();
                    let next = if dy < -0.1 {
                        (cur + 2).min(max_scroll)
                    } else if dy > 0.1 {
                        cur.saturating_sub(2)
                    } else {
                        cur
                    };
                    if next != cur {
                        s.menu_nav.set_scroll_offset(next);
                        cx.notify();
                    }
                });
            });
        }

        if pane.total_entries > pane.visible_rows {
            let track_h = if pane.folder_title.is_some() {
                282.0f32
            } else {
                316.0f32
            };
            let thumb_h = ((pane.visible_rows as f32 / pane.total_entries as f32) * track_h)
                .clamp(28.0, track_h);
            let frac = if max_scroll > 0 {
                pane.scroll_offset as f32 / max_scroll as f32
            } else {
                0.0
            };
            let thumb_top = frac * (track_h - thumb_h);
            scroll_wrap = scroll_wrap.child(
                div()
                    .relative()
                    .w(px(5.0))
                    .h(px(track_h))
                    .rounded(px(3.0))
                    .bg(rgba(p.btn_hover_rgba))
                    .flex_shrink_0()
                    .child(
                        div()
                            .absolute()
                            .top(px(thumb_top))
                            .left(px(0.0))
                            .w(px(5.0))
                            .h(px(thumb_h))
                            .rounded(px(3.0))
                            .bg(rgb(p.subtext)),
                    ),
            );
        }

        pane_col.child(scroll_wrap).into_any_element()
    }

    fn render_renku_menu(
        &self,
        section: MenuSection,
        anchor_local: ScreenRect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let (
            p,
            cur_pos,
            always_on_top,
            show_previews,
            tr_apps,
            tr_prefs,
            tr_pos,
            tr_aot,
            tr_prev,
            tr_deskbar_prefs,
            tr_restart,
            tr_shutdown,
            pane_labels,
            pos_labels,
            active_pane,
            slide_render,
            request_next_frame,
        ) = self.model.update(cx, |st, _| {
            let p = st.palette();
            let cur_pos = st.settings.position;
            let always_on_top = st.settings.always_on_top;
            let show_previews = st.settings.show_window_previews;
            let tr_apps = st.catalog.tr("Applications").to_string();
            let tr_prefs = st.catalog.tr("Preferences").to_string();
            let tr_pos = st.catalog.tr("Position").to_string();
            let tr_aot = st.catalog.tr("Always on top").to_string();
            let tr_prev = st.catalog.tr("Window previews").to_string();
            let tr_deskbar_prefs = st.catalog.tr("Deskbar Preferences…").to_string();
            let tr_restart = st.catalog.tr("Restart").to_string();
            let tr_shutdown = st.catalog.tr("Shut Down").to_string();
            let pane_labels = MenuPaneLabels {
                pin_short: st.catalog.tr("Pin").to_string(),
                unpin_short: st.catalog.tr("Unpin").to_string(),
                empty_folder: st.catalog.tr("Empty folder").to_string(),
            };
            let pos_labels: Vec<(DeskbarPosition, String)> = DeskbarPosition::ALL
                .iter()
                .map(|&pos| (pos, st.catalog.tr(pos.label_key()).to_string()))
                .collect();

            let mut active_pane: Option<PreparedMenuPane> = None;
            let mut slide_render: Option<(
                renku_deskbar::menu::MenuSlidePose,
                Arc<PreparedMenuPane>,
            )> = None;
            let mut request_next_frame = false;

            if section != MenuSection::Position {
                let prepared = st.prepare_active_menu_pane(section);
                st.menu_nav.set_scroll_offset(prepared.scroll_offset);
                active_pane = Some(prepared);

                let mut clear_slide = false;
                if let Some(anim) = st.menu_slide.as_ref() {
                    let u = anim.frozen_progress.unwrap_or_else(|| {
                        anim.started_at.elapsed().as_secs_f32() / MENU_SLIDE_DURATION_SECS
                    });
                    let pose = eval_menu_slide(anim.direction, u, MENU_PANE_WIDTH);
                    if pose.finished && anim.frozen_progress.is_none() {
                        clear_slide = true;
                    } else {
                        slide_render = Some((pose, Arc::clone(&anim.outgoing)));
                        if anim.frozen_progress.is_none() {
                            request_next_frame = true;
                        }
                    }
                }
                if clear_slide {
                    st.menu_slide = None;
                }
            }
            (
                p,
                cur_pos,
                always_on_top,
                show_previews,
                tr_apps,
                tr_prefs,
                tr_pos,
                tr_aot,
                tr_prev,
                tr_deskbar_prefs,
                tr_restart,
                tr_shutdown,
                pane_labels,
                pos_labels,
                active_pane,
                slide_render,
                request_next_frame,
            )
        });

        if request_next_frame {
            window.request_animation_frame();
        }

        let make_tab = |id: &'static str, label: String, tab: MenuSection| {
            let active = section == tab;
            let m = self.model.clone();
            div()
                .id(id)
                .cursor_pointer()
                .flex_1()
                .h(px(26.0))
                .rounded(px(5.0))
                .bg(if active {
                    rgba(rgb_alpha(RENKU_BLUE_HEX, 0.92))
                } else {
                    rgba(p.btn_hover_rgba)
                })
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.5))
                .text_color(rgb(if active { 0xFFFFFF } else { p.text }))
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    m.update(cx, |s, cx| {
                        s.reset_menu_navigation();
                        s.popover = PopoverMode::RenkuMenu {
                            section: tab,
                            anchor_local,
                        };
                        cx.notify();
                    });
                })
                .child(SharedString::from(label))
        };

        let tabs = div()
            .w_full()
            .flex()
            .flex_row()
            .gap(px(5.0))
            .child(make_tab("db-menu-tab-apps", tr_apps, MenuSection::Applications))
            .child(make_tab("db-menu-tab-prefs", tr_prefs, MenuSection::Preferences))
            .child(make_tab("db-menu-tab-pos", tr_pos, MenuSection::Position));

        let mut body = div()
            .flex_1()
            .w_full()
            .py(px(6.0))
            .flex()
            .flex_col()
            .gap(px(3.0))
            .overflow_hidden();

        if section == MenuSection::Position {
            let mut pos_grid = div()
                .w_full()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(6.0));
            for (pos, label) in pos_labels {
                let selected = pos == cur_pos;
                let m = self.model.clone();
                pos_grid = pos_grid.child(
                    div()
                        .id(("db-pos-opt", pos.to_haiku_location() as usize))
                        .cursor_pointer()
                        .w(px(146.0))
                        .h(px(42.0))
                        .px(px(10.0))
                        .rounded(px(6.0))
                        .bg(rgba(if selected {
                            p.btn_active_rgba
                        } else {
                            p.pill_bg_rgba
                        }))
                        .border_1()
                        .border_color(rgb(if selected {
                            HAIKU_GOLD_HEX
                        } else {
                            p.card_border
                        }))
                        .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            m.update(cx, |s, cx| s.set_position(pos, true, cx));
                        })
                        .child(
                            img(deskbar_icon_image(
                                DeskbarIcon::PositionGlyph(pos),
                                20,
                                p.text,
                            ))
                            .w(px(20.0))
                            .h(px(20.0)),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(rgb(p.text))
                                .child(SharedString::from(label)),
                        ),
                );
            }
            body = body.child(pos_grid);

            let make_toggle =
                |id: &'static str, label: String, checked: bool, on_click: Box<dyn Fn(&mut App)>| {
                    div()
                        .id(id)
                        .cursor_pointer()
                        .w_full()
                        .h(px(32.0))
                        .px(px(10.0))
                        .mt(px(4.0))
                        .rounded(px(6.0))
                        .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            on_click(cx);
                        })
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(rgb(p.text))
                                .child(SharedString::from(label)),
                        )
                        .child(
                            div()
                                .w(px(30.0))
                                .h(px(16.0))
                                .rounded(px(8.0))
                                .bg(rgb(if checked { RENKU_BLUE_HEX } else { p.dim_icon }))
                                .flex()
                                .items_center()
                                .px(px(2.0))
                                .when(checked, |d| d.justify_end())
                                .child(
                                    div()
                                        .w(px(12.0))
                                        .h(px(12.0))
                                        .rounded(px(6.0))
                                        .bg(rgb(0xFFFFFF)),
                                ),
                        )
                };

            let m_aot = self.model.clone();
            let m_prev = self.model.clone();
            let m_prefs = self.model.clone();
            body = body
                .child(make_toggle(
                    "db-tog-aot",
                    tr_aot,
                    always_on_top,
                    Box::new(move |cx| {
                        m_aot.update(cx, |s, cx| {
                            let next = !s.settings.always_on_top;
                            s.set_always_on_top(next, cx);
                        });
                    }),
                ))
                .child(make_toggle(
                    "db-tog-previews",
                    tr_prev,
                    show_previews,
                    Box::new(move |cx| {
                        m_prev.update(cx, |s, cx| {
                            s.settings.show_window_previews = !s.settings.show_window_previews;
                            s.save_settings();
                            cx.notify();
                        });
                    }),
                ))
                .child(
                    div()
                        .w_full()
                        .h(px(1.0))
                        .my(px(4.0))
                        .bg(rgb(p.divider)),
                )
                .child(
                    div()
                        .id("db-open-prefs")
                        .cursor_pointer()
                        .w_full()
                        .h(px(32.0))
                        .px(px(10.0))
                        .rounded(px(6.0))
                        .bg(rgba(p.pill_bg_rgba))
                        .border_1()
                        .border_color(rgb(p.card_border))
                        .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            m_prefs.update(cx, |s, cx| s.hide_popover(cx));
                            bridge::launch_path(
                                renku_deskbar::autostart::RENKU_DESKBAR_PREFS_PATH,
                            );
                        })
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(rgb(p.text))
                                .child(SharedString::from(tr_deskbar_prefs)),
                        )
                        .child(
                            img(deskbar_icon_image(DeskbarIcon::ChevronRight, 13, p.subtext))
                                .w(px(13.0))
                                .h(px(13.0)),
                        ),
                );
        } else if let Some(in_pane) = active_pane {
            let incoming_el = self.build_menu_pane(&in_pane, section, 0, true, p, &pane_labels);
            if let Some((pose, out_pane)) = slide_render {
                let outgoing_el =
                    self.build_menu_pane(&out_pane, section, 1, false, p, &pane_labels);
                body = body.child(
                    div()
                        .relative()
                        .flex_1()
                        .w_full()
                        .overflow_hidden()
                        .child(
                            div()
                                .absolute()
                                .top(px(0.0))
                                .bottom(px(0.0))
                                .left(px(pose.outgoing_x))
                                .w_full()
                                .opacity(pose.outgoing_alpha)
                                .flex()
                                .flex_col()
                                .child(outgoing_el),
                        )
                        .child(
                            div()
                                .absolute()
                                .top(px(0.0))
                                .bottom(px(0.0))
                                .left(px(pose.incoming_x))
                                .w_full()
                                .opacity(pose.incoming_alpha)
                                .flex()
                                .flex_col()
                                .child(incoming_el),
                        ),
                );
            } else {
                body = body.child(incoming_el);
            }
        }

        // Bottom power bar
        let footer = div()
            .w_full()
            .pt(px(8.0))
            .border_t_1()
            .border_color(rgb(p.footer_sep))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .id("db-menu-restart")
                    .cursor_pointer()
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .on_mouse_down(MouseButton::Left, {
                        let m = self.model.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            m.update(cx, |s, cx| s.hide_popover(cx));
                            bridge::system_power(true);
                        }
                    })
                    .child(
                        img(deskbar_icon_image(DeskbarIcon::Restart, 14, p.text))
                            .w(px(14.0))
                            .h(px(14.0)),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(p.text))
                            .child(SharedString::from(tr_restart)),
                    ),
            )
            .child(
                div()
                    .id("db-menu-shutdown")
                    .cursor_pointer()
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .hover(|s| s.bg(rgba(rgb_alpha(RUBY_BADGE_HEX, 0.22))))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .on_mouse_down(MouseButton::Left, {
                        let m = self.model.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            m.update(cx, |s, cx| s.hide_popover(cx));
                            bridge::system_power(false);
                        }
                    })
                    .child(
                        img(deskbar_icon_image(DeskbarIcon::Power, 14, RUBY_BADGE_HEX))
                            .w(px(14.0))
                            .h(px(14.0)),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(p.text))
                            .child(SharedString::from(tr_shutdown)),
                    ),
            );

        div()
            .id("db-renku-menu-pop")
            .size_full()
            .p(px(10.0))
            .bg(rgb(p.popover_bg))
            .border_1()
            .border_color(rgb(p.popover_border))
            .flex()
            .flex_col()
            .justify_between()
            .child(tabs)
            .child(body)
            .child(footer)
            .into_any_element()
    }

    fn render_context_menu(
        &self,
        target: ContextMenuTarget,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let (p, tr_open, tr_new, tr_pin, tr_earlier, tr_later, tr_quit) = {
            let st = self.model.read(cx);
            let pin = if target.is_pinned {
                st.catalog.tr("Unpin").to_string()
            } else {
                st.catalog.tr("Pin to Deskbar").to_string()
            };
            (
                st.palette(),
                st.catalog.tr("Open").to_string(),
                st.catalog.tr("New Window").to_string(),
                pin,
                st.catalog.tr("Move Earlier").to_string(),
                st.catalog.tr("Move Later").to_string(),
                st.catalog.tr("Quit").to_string(),
            )
        };

        let make_row = |id: &'static str, label: String, danger: bool, action: Box<dyn Fn(&mut App)>| {
            div()
                .id(id)
                .cursor_pointer()
                .w_full()
                .h(px(28.0))
                .px(px(10.0))
                .rounded(px(5.0))
                .hover(|s| {
                    s.bg(rgba(if danger {
                        rgb_alpha(RUBY_BADGE_HEX, 0.22)
                    } else {
                        p.btn_hover_rgba
                    }))
                })
                .flex()
                .items_center()
                .text_size(px(12.0))
                .text_color(rgb(if danger { RUBY_BADGE_HEX } else { p.text }))
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    action(cx);
                })
                .child(SharedString::from(label))
        };

        let mut col = div()
            .id("db-ctx-menu")
            .size_full()
            .p(px(8.0))
            .bg(rgb(p.popover_bg))
            .border_1()
            .border_color(rgb(p.popover_border))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .px(px(10.0))
                    .pb(px(5.0))
                    .mb(px(3.0))
                    .border_b_1()
                    .border_color(rgb(p.footer_sep))
                    .text_size(px(12.0))
                    .text_color(rgb(p.subtext))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(SharedString::from(target.name.clone())),
            );

        let m1 = self.model.clone();
        let t1 = target.clone();
        col = col.child(make_row(
            "db-ctx-open",
            tr_open,
            false,
            Box::new(move |cx| {
                m1.update(cx, |s, cx| {
                    s.activate_or_launch_app(&t1.path, &t1.signature, &t1.team_ids, cx);
                });
            }),
        ));

        let m2 = self.model.clone();
        let t2 = target.clone();
        col = col.child(make_row(
            "db-ctx-new",
            tr_new,
            false,
            Box::new(move |cx| {
                if !t2.path.is_empty() {
                    let _ = bridge::launch_path(&t2.path);
                } else if !t2.signature.is_empty() {
                    let _ = bridge::launch_signature(&t2.signature);
                }
                m2.update(cx, |s, cx| s.hide_popover(cx));
            }),
        ));

        let m3 = self.model.clone();
        let t3 = target.clone();
        col = col.child(make_row(
            "db-ctx-pin",
            tr_pin,
            false,
            Box::new(move |cx| {
                m3.update(cx, |s, cx| {
                    if t3.is_pinned {
                        s.pinned_store.unpin(&t3.signature, &t3.path);
                    } else {
                        s.pinned_store.pin(PinnedApp {
                            signature: t3.signature.clone(),
                            path: t3.path.clone(),
                            display_name: t3.name.clone(),
                        });
                    }
                    s.commit_pin_mutation(true, cx);
                });
            }),
        ));

        if let Some(idx) = target.pinned_index {
            if idx > 0 {
                let m_e = self.model.clone();
                let te = target.clone();
                col = col.child(make_row(
                    "db-ctx-earlier",
                    tr_earlier,
                    false,
                    Box::new(move |cx| {
                        m_e.update(cx, |s, cx| {
                            s.pinned_store.shift_app(&te.signature, &te.path, -1);
                            s.commit_pin_mutation(true, cx);
                        });
                    }),
                ));
            }
            if idx + 1 < target.pinned_total {
                let m_l = self.model.clone();
                let tl = target.clone();
                col = col.child(make_row(
                    "db-ctx-later",
                    tr_later,
                    false,
                    Box::new(move |cx| {
                        m_l.update(cx, |s, cx| {
                            s.pinned_store.shift_app(&tl.signature, &tl.path, 1);
                            s.commit_pin_mutation(true, cx);
                        });
                    }),
                ));
            }
        }

        if target.running {
            let m_q = self.model.clone();
            let teams = target.team_ids.clone();
            col = col.child(make_row(
                "db-ctx-quit",
                tr_quit,
                true,
                Box::new(move |cx| {
                    for &tid in &teams {
                        bridge::quit_team(tid);
                    }
                    m_q.update(cx, |s, cx| {
                        s.refresh_teams();
                        s.hide_popover(cx);
                        cx.notify();
                    });
                }),
            ));
        }

        col.into_any_element()
    }
}

impl Render for PopoverView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stale: Vec<Arc<RenderImage>> = self.model.update(cx, |s, _| {
            std::mem::take(&mut s.stale_preview_images)
        });
        for img in stale {
            let _ = window.drop_image(img);
        }
        let mode = self.model.read(cx).popover.clone();
        let m_esc = self.model.clone();
        let content: gpui::AnyElement = match mode {
            PopoverMode::Hidden => div().size_full().into_any_element(),
            PopoverMode::WindowPreview(c) => self.render_window_preview(c, cx),
            PopoverMode::RenkuMenu {
                section,
                anchor_local,
            } => self.render_renku_menu(section, anchor_local, window, cx),
            PopoverMode::AppContext(target) => self.render_context_menu(target, cx),
        };
        div()
            .id("db-popover-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .on_key_down(move |ev: &KeyDownEvent, _, cx| match ev.keystroke.key.as_str() {
                "escape" => {
                    m_esc.update(cx, |s, cx| {
                        let _ = s.hover_ctrl.dismiss();
                        s.hide_popover(cx);
                    });
                }
                "backspace" | "left" => {
                    m_esc.update(cx, |s, cx| {
                        if let PopoverMode::RenkuMenu { section, .. } = s.popover
                            && section != MenuSection::Position
                        {
                            s.close_menu_folder(section, cx);
                        }
                    });
                }
                _ => {}
            })
            .child(content)
    }
}
