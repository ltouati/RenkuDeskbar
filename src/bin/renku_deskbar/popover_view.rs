// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Reusable floating GPUI Popover surface (`Window 1`) hosting Concept C
//! live roll-over window previews (with multi-window paging, workspace &
//! minimized badges), compact non-running app tooltips, the RenkuOS App Menu
//! (with Recent, inline type-to-filter search, keyboard navigation, and
//! About RenkuOS), clock right-click menu, overflow running apps list, and
//! app context menus.

use crate::model::DeskbarModel;
use crate::types::{
    ContextMenuTarget, HAIKU_GOLD_HEX, MenuPaneLabels, Palette, PopoverMode, PreparedMenuPane,
    PreviewContent, RENKU_BLUE_HEX, RUBY_BADGE_HEX, render_app_fallback_badge, rgb_alpha,
};
use gpui::prelude::FluentBuilder;
use gpui::{
    App, Context, ElementId, Entity, FocusHandle, ImageSource, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseMoveEvent, ParentElement, Render, RenderImage, ScrollDelta,
    ScrollEvent, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, img,
    px, relative, rgb, rgba,
};
use renku_deskbar::bridge;
use renku_deskbar::deskbar_anim::{
    DESKBAR_HIGHLIGHT_MS, DESKBAR_TOGGLE_MS, unique_window_token_id,
};
use renku_deskbar::icons::{DeskbarIcon, deskbar_icon_image};
use renku_kit::CaretBlinkState;
use renku_kit::animation::{AnimColor, Motion, RenkuAnimateExt, ms};
use std::collections::HashMap;
use renku_deskbar::menu::{
    MENU_SLIDE_DURATION_SECS, MenuMetrics, MenuSection, eval_menu_slide, is_unsafe_ui_char,
};
use renku_deskbar::pinned::{PinnedApp, RunningAppEntry};
use renku_deskbar::position::{DeskbarPosition, ScreenRect};
use renku_deskbar::preview::{
    PREVIEW_CARD_GAP, PREVIEW_CARD_H, PREVIEW_CARD_W, PREVIEW_PADDING, PreviewAnchor,
    eval_popover_open_anim, preview_page_count, preview_page_slice, truncate_title,
    window_workspace_badge,
};
use std::sync::Arc;

const ABOUT_SYSTEM_PATH: &str = "/boot/system/apps/AboutSystem";
const TIME_PREFS_PATH: &str = "/boot/system/preferences/Time";

#[derive(Debug, Clone, Copy)]
struct MenuScrollDrag {
    anchor_y: f32,
    anchor_offset: usize,
    travel_px: f32,
    max_scroll: usize,
    visible_rows: usize,
}

fn is_renku_menu_search_visible(mode: &PopoverMode) -> bool {
    matches!(
        mode,
        PopoverMode::RenkuMenu { section, .. } if *section != MenuSection::Position
    )
}

pub struct PopoverView {
    model: Entity<DeskbarModel>,
    focus_handle: FocusHandle,
    search_caret: CaretBlinkState,
    was_search_visible: bool,
    menu_scroll_drag: Option<MenuScrollDrag>,
    _sub: Subscription,
}

impl PopoverView {
    pub fn new(model: Entity<DeskbarModel>, cx: &mut Context<Self>) -> Self {
        let _sub = cx.observe(&model, |this, model, cx| {
            let search_visible = is_renku_menu_search_visible(&model.read(cx).popover);
            if !search_visible {
                this.search_caret.disarm();
                this.menu_scroll_drag = None;
            } else if !this.was_search_visible {
                this.search_caret.reset();
            }
            this.was_search_visible = search_visible;
            cx.notify();
        });
        Self {
            model,
            focus_handle: cx.focus_handle(),
            search_caret: CaretBlinkState::new(),
            was_search_visible: false,
            menu_scroll_drag: None,
            _sub,
        }
    }

    #[cfg(test)]
    pub fn is_search_caret_armed(&self) -> bool {
        self.search_caret.is_timer_armed()
    }

    #[cfg(test)]
    pub fn is_search_caret_visible(&self) -> bool {
        self.search_caret.is_visible()
    }

    fn clear_menu_search(&mut self, cx: &mut Context<Self>) {
        self.search_caret.reset();
        self.menu_scroll_drag = None;
        self.model.update(cx, |s, cx| {
            s.menu_search.clear();
            s.menu_selected_idx = 0;
            s.menu_keyboard_active = false;
            s.menu_nav.set_scroll_offset(0);
            cx.notify();
        });
    }

    fn apply_menu_scroll_offset(
        &mut self,
        next: usize,
        max_scroll: usize,
        visible_rows: usize,
        cx: &mut Context<Self>,
    ) {
        let clamped = next.min(max_scroll);
        self.model.update(cx, |s, cx| {
            if clamped != s.menu_nav.scroll_offset() {
                s.menu_nav.set_scroll_offset(clamped);
                if s.menu_keyboard_active && visible_rows > 0 {
                    let end = clamped + visible_rows - 1;
                    s.menu_selected_idx = s.menu_selected_idx.clamp(clamped, end);
                }
                cx.notify();
            }
        });
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        match key {
            "escape" => {
                let clear_only = {
                    let st = self.model.read(cx);
                    matches!(st.popover, PopoverMode::RenkuMenu { .. }) && !st.menu_search.is_empty()
                };
                if clear_only {
                    self.clear_menu_search(cx);
                    return;
                }
                self.search_caret.disarm();
                self.menu_scroll_drag = None;
                self.model.update(cx, |s, cx| {
                    let _ = s.hover_ctrl.dismiss();
                    s.hide_popover(cx);
                });
            }
            "backspace" => {
                let mut mutated_search = false;
                self.model.update(cx, |s, cx| {
                    if let PopoverMode::RenkuMenu { section, .. } = s.popover {
                        if !s.menu_search.is_empty() {
                            s.menu_search.pop();
                            s.menu_selected_idx = 0;
                            if s.menu_search.trim().is_empty() {
                                s.menu_keyboard_active = false;
                            }
                            s.menu_nav.set_scroll_offset(0);
                            mutated_search = true;
                            cx.notify();
                        } else if section != MenuSection::Position {
                            s.close_menu_folder(section, cx);
                        }
                    }
                });
                if mutated_search {
                    self.search_caret.reset();
                }
            }
            "left" => {
                self.model.update(cx, |s, cx| {
                    if let PopoverMode::RenkuMenu { section, .. } = s.popover
                        && s.menu_search.is_empty()
                        && section != MenuSection::Position
                    {
                        s.menu_selected_idx = 0;
                        s.close_menu_folder(section, cx);
                    }
                });
            }
            "right" => {
                self.model.update(cx, |s, cx| {
                    if let PopoverMode::RenkuMenu { section, .. } = s.popover
                        && s.menu_search.is_empty()
                        && s.menu_keyboard_active
                        && section != MenuSection::Position
                        && let Some((name, _, true)) = s.resolve_selected_menu_row(section)
                    {
                        s.menu_selected_idx = 0;
                        s.open_menu_folder(section, name, None, cx);
                    }
                });
            }
            "up" | "down" => {
                let move_down = key == "down";
                self.model.update(cx, |s, cx| {
                    if let PopoverMode::RenkuMenu { section, .. } = s.popover
                        && section != MenuSection::Position
                    {
                        let pane = s.prepare_active_menu_pane(section);
                        if pane.total_entries == 0 {
                            return;
                        }
                        let was_active = s.menu_has_active_selection();
                        s.menu_keyboard_active = true;
                        let next = if !was_active {
                            if move_down {
                                pane.scroll_offset.min(pane.total_entries - 1)
                            } else {
                                (pane.scroll_offset + pane.rows.len())
                                    .saturating_sub(1)
                                    .min(pane.total_entries - 1)
                            }
                        } else {
                            let cur = s.menu_selected_idx.min(pane.total_entries - 1);
                            if move_down {
                                (cur + 1).min(pane.total_entries - 1)
                            } else {
                                cur.saturating_sub(1)
                            }
                        };
                        s.menu_selected_idx = next;
                        let scroll = s.menu_nav.scroll_offset();
                        if next < scroll {
                            s.menu_nav.set_scroll_offset(next);
                        } else if next >= scroll + pane.visible_rows {
                            s.menu_nav
                                .set_scroll_offset(next + 1 - pane.visible_rows);
                        }
                        cx.notify();
                    }
                });
            }
            "enter" | "return" => {
                self.model.update(cx, |s, cx| {
                    if let PopoverMode::RenkuMenu { section, .. } = s.popover
                        && section != MenuSection::Position
                        && s.menu_has_active_selection()
                        && let Some((name, path, is_folder)) =
                            s.resolve_selected_menu_row(section)
                    {
                        if is_folder {
                            s.menu_selected_idx = 0;
                            s.open_menu_folder(section, name, None, cx);
                        } else {
                            let _ = bridge::launch_path(&path);
                            s.hide_popover(cx);
                        }
                    }
                });
            }
            _ => {
                let mods = ev.keystroke.modifiers;
                if mods.control || mods.alt || mods.platform {
                    return;
                }
                if let Some(ch_str) = ev.keystroke.key_char.as_deref() {
                    let valid: String = ch_str
                        .chars()
                        .filter(|&c| !is_unsafe_ui_char(c))
                        .take(48)
                        .collect();
                    if valid.is_empty() {
                        return;
                    }
                    let mut typed = false;
                    self.model.update(cx, |s, cx| {
                        if let PopoverMode::RenkuMenu {
                            ref mut section, ..
                        } = s.popover
                        {
                            if s.menu_search.is_empty() && valid.trim().is_empty() {
                                return;
                            }
                            if *section == MenuSection::Position {
                                *section = MenuSection::Applications;
                            }
                            let remaining = 48usize.saturating_sub(s.menu_search.chars().count());
                            if remaining > 0 {
                                let to_add: String = valid.chars().take(remaining).collect();
                                s.menu_search.push_str(&to_add);
                                s.menu_selected_idx = 0;
                                s.menu_keyboard_active = true;
                                s.menu_nav.set_scroll_offset(0);
                                typed = true;
                                cx.notify();
                            }
                        }
                    });
                    if typed {
                        self.search_caret.reset();
                    }
                }
            }
        }
    }

    fn render_app_tooltip(&self, name: String, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (p, mm) = {
            let st = self.model.read(cx);
            (st.palette(), st.menu_metrics())
        };
        div()
            .id("db-app-tooltip")
            .size_full()
            .px(px(10.0))
            .bg(rgb(p.popover_bg))
            .border_1()
            .border_color(rgb(p.popover_border))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .on_hover({
                let m = self.model.clone();
                move |hovering: &bool, _, cx| {
                    m.update(cx, |s, _| s.hover_ctrl.on_popover_hover(*hovering));
                }
            })
            .child(
                div()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(mm.item_font))
                    .text_color(rgb(p.text))
                    .child(SharedString::from(truncate_title(&name, 28))),
            )
            .into_any_element()
    }

    fn render_window_preview(
        &self,
        content: PreviewContent,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let (p, mm, tr_new, tr_pin_label, tr_empty, tr_minimized) = {
            let st = self.model.read(cx);
            let pin_label = if content.anchor.is_pinned {
                st.catalog.tr("Unpin").to_string()
            } else {
                st.catalog.tr("Pin to Deskbar").to_string()
            };
            (
                st.palette(),
                st.menu_metrics(),
                st.catalog.tr("New Window").to_string(),
                pin_label,
                st.catalog.tr("No open windows").to_string(),
                st.catalog.tr("Minimized").to_string(),
            )
        };

        let total_windows = content.windows.len();
        let total_pages = preview_page_count(total_windows);
        let cur_page = content.page.min(total_pages.saturating_sub(1));
        let page_range = preview_page_slice(total_windows, cur_page);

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
                    .text_size(px(mm.item_font))
                    .text_color(rgb(p.subtext))
                    .child(SharedString::from(tr_empty)),
            );
        } else {
            let mut seen_tokens: HashMap<u32, usize> = HashMap::new();
            for wcard in &content.windows[page_range] {
                let tok = wcard.info.token;
                let tok_id = unique_window_token_id(&mut seen_tokens, tok);
                let ws_mask = wcard.info.workspaces;
                let is_active = wcard.info.is_active;
                let is_minimized = wcard.info.is_minimized;
                let ws_badge = window_workspace_badge(
                    ws_mask,
                    content.current_ws,
                    content.workspace_count,
                );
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
                    if ws_badge.is_some() { 19 } else { 25 },
                );

                let mut thumb_wrap = div()
                    .relative()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .child(if let Some(img_ref) = wcard.thumbnail.clone() {
                        div()
                            .size_full()
                            .opacity(if is_minimized { 0.52 } else { 1.0 })
                            .child(img(ImageSource::Render(img_ref)).w_full().h_full())
                            .into_any_element()
                    } else {
                        div()
                            .w_full()
                            .h_full()
                            .bg(rgb(p.card_bg))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(mm.footer_font))
                            .text_color(rgb(p.subtext))
                            .child(SharedString::from(title.clone()))
                            .into_any_element()
                    });

                if is_minimized {
                    thumb_wrap = thumb_wrap.child(
                        div()
                            .absolute()
                            .bottom(px(6.0))
                            .right(px(6.0))
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(rgba(rgb_alpha(0x10141C, 0.84)))
                            .text_size(px(mm.badge_font))
                            .text_color(rgb(0xF2F5FA))
                            .child(SharedString::from(tr_minimized.clone())),
                    );
                }

                let mut titlebar = div()
                    .w_full()
                    .h(px((24.0 * mm.scale).round().min(34.0)))
                    .px(px(7.0))
                    .bg(rgb(tab_bg))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(5.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(mm.search_font.min(16.0)))
                            .text_color(rgb(tab_fg))
                            .child(SharedString::from(title)),
                    );

                if let Some(badge) = ws_badge {
                    titlebar = titlebar.child(
                        div()
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(3.0))
                            .bg(rgb(RENKU_BLUE_HEX))
                            .text_size(px(mm.badge_font.min(13.0)))
                            .text_color(rgb(0xFFFFFF))
                            .flex_shrink_0()
                            .child(SharedString::from(badge)),
                    );
                }

                let (close_btn, close_icon) = mm.preview_close_button_size();
                titlebar = titlebar.child(
                    div()
                        .id(("db-prev-close", tok_id))
                        .cursor_pointer()
                        .w(px(close_btn))
                        .h(px(close_btn))
                        .rounded(px((4.0 * mm.scale).round()))
                        .hover(|s| s.bg(rgba(rgb_alpha(RUBY_BADGE_HEX, 0.85))))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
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
                            img(deskbar_icon_image(
                                DeskbarIcon::Close,
                                close_icon as u32,
                                tab_fg,
                            ))
                            .w(px(close_icon))
                            .h(px(close_icon)),
                        ),
                );

                let card_border_col = if is_active {
                    HAIKU_GOLD_HEX
                } else {
                    p.card_border
                };
                let card = div()
                    .id(("db-prev-card", tok_id))
                    .cursor_pointer()
                    .w(px(PREVIEW_CARD_W))
                    .h(px(PREVIEW_CARD_H))
                    .rounded(px(7.0))
                    .bg(rgb(p.card_bg))
                    .border_1()
                    .border_color(rgb(card_border_col))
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
                    .child(titlebar.animate_bg(
                        ("db-prev-tab-bg", tok_id),
                        tab_bg,
                        Motion::ease_out(ms(DESKBAR_HIGHLIGHT_MS)),
                    ))
                    .child(thumb_wrap)
                    .animate_border_color(
                        ("db-prev-card-border", tok_id),
                        card_border_col,
                        Motion::ease_out(ms(DESKBAR_HIGHLIGHT_MS)),
                    );

                cards_row = cards_row.child(card);
            }
        }

        let anchor_new = content.anchor.clone();
        let anchor_pin = content.anchor.clone();
        let mut footer = div()
            .w_full()
            .pt(px(8.0))
            .mt(px(4.0))
            .border_t_1()
            .border_color(rgb(p.footer_sep))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .child(
                div()
                    .id("db-prev-new-win")
                    .cursor_pointer()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .text_size(px(mm.item_font))
                    .text_color(rgb(p.text))
                    .on_mouse_down(MouseButton::Left, {
                        let m = self.model.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            m.update(cx, |s, cx| {
                                s.launch_new_window(&anchor_new.path, &anchor_new.signature, cx);
                            });
                        }
                    })
                    .child(SharedString::from(tr_new)),
            );

        if total_pages > 1 {
            let prev_enabled = cur_page > 0;
            let next_enabled = cur_page + 1 < total_pages;
            let (page_btn, page_icon) = mm.preview_page_button_size();
            let page_r = (4.0 * mm.scale).round();
            footer = footer.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px((4.0 * mm.scale).round()))
                    .child(
                        div()
                            .id("db-prev-page-left")
                            .w(px(page_btn))
                            .h(px(page_btn))
                            .rounded(px(page_r))
                            .when(prev_enabled, |d| {
                                let m = self.model.clone();
                                d.cursor_pointer()
                                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        cx.stop_propagation();
                                        m.update(cx, |s, cx| {
                                            s.set_preview_page(cur_page.saturating_sub(1), cx);
                                        });
                                    })
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                img(deskbar_icon_image(
                                    DeskbarIcon::ChevronLeft,
                                    page_icon as u32,
                                    if prev_enabled { p.text } else { p.dim_icon },
                                ))
                                .w(px(page_icon))
                                .h(px(page_icon)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(mm.footer_font))
                            .text_color(rgb(p.subtext))
                            .child(SharedString::from(format!(
                                "{} / {}",
                                cur_page + 1,
                                total_pages
                            ))),
                    )
                    .child(
                        div()
                            .id("db-prev-page-right")
                            .w(px(page_btn))
                            .h(px(page_btn))
                            .rounded(px(page_r))
                            .when(next_enabled, |d| {
                                let m = self.model.clone();
                                d.cursor_pointer()
                                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        cx.stop_propagation();
                                        m.update(cx, |s, cx| {
                                            s.set_preview_page(cur_page + 1, cx);
                                        });
                                    })
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                img(deskbar_icon_image(
                                    DeskbarIcon::ChevronRight,
                                    page_icon as u32,
                                    if next_enabled { p.text } else { p.dim_icon },
                                ))
                                .w(px(page_icon))
                                .h(px(page_icon)),
                            ),
                    ),
            );
        } else {
            footer = footer.child(div().w(px(3.0)).h(px(3.0)).rounded(px(2.0)).bg(rgb(p.subtext)));
        }

        footer = footer.child(
            div()
                .id("db-prev-toggle-pin")
                .cursor_pointer()
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(5.0))
                .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                .text_size(px(mm.item_font))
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
            .on_scroll({
                let m = self.model.clone();
                move |ev: &ScrollEvent, _, cx| {
                    if total_pages <= 1 {
                        return;
                    }
                    let dy = match ev.delta {
                        ScrollDelta::Lines(delta) => delta.y,
                        ScrollDelta::Pixels(delta) => f32::from(delta.y) / 24.0,
                    };
                    if dy < -0.1 && cur_page + 1 < total_pages {
                        m.update(cx, |s, cx| s.set_preview_page(cur_page + 1, cx));
                    } else if dy > 0.1 && cur_page > 0 {
                        m.update(cx, |s, cx| s.set_preview_page(cur_page - 1, cx));
                    }
                }
            })
            .child(cards_row)
            .child(footer)
            .into_any_element()
    }

    #[expect(clippy::too_many_arguments, reason = "menu pane builder binds visual theme, navigation section, and selection highlight")]
    fn build_menu_pane(
        &self,
        pane: &PreparedMenuPane,
        section: MenuSection,
        pane_tag: usize,
        interactive: bool,
        search_active: bool,
        selected_rel: Option<usize>,
        p: Palette,
        mm: MenuMetrics,
        menu_h: f32,
        labels: &MenuPaneLabels,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let icon_u32 = mm.icon_size as u32;
        let chevron_u32 = (mm.small_icon_size - 1.0).max(12.0) as u32;
        let back_icon_u32 = (mm.small_icon_size + 1.0).round() as u32;
        let mut pane_col = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden();

        if let Some(title) = &pane.folder_title {
            let mut back_row = div()
                .id(("db-menu-back", pane_tag))
                .w_full()
                .h(px(mm.row_h))
                .px(px(6.0))
                .rounded(px(5.0))
                .bg(rgba(p.pill_bg_rgba))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(
                    img(deskbar_icon_image(
                        DeskbarIcon::ChevronLeft,
                        back_icon_u32,
                        p.text,
                    ))
                    .w(px(back_icon_u32 as f32))
                    .h(px(back_icon_u32 as f32))
                    .flex_shrink_0(),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(mm.heading_font))
                        .text_color(rgb(p.text))
                        .child(SharedString::from(title.clone())),
                )
                .child(
                    div()
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(rgba(p.btn_hover_rgba))
                        .text_size(px(mm.badge_font))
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
            let empty_msg = if search_active {
                labels.no_results.clone()
            } else if section == MenuSection::Recent {
                labels.empty_recent.clone()
            } else {
                labels.empty_folder.clone()
            };
            list_col = list_col.child(
                div()
                    .flex_1()
                    .w_full()
                    .py(px((24.0 * mm.scale).round()))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px((10.0 * mm.scale).round()))
                    .child(
                        div()
                            .text_size(px(mm.item_font))
                            .text_color(rgb(p.subtext))
                            .child(SharedString::from(empty_msg)),
                    )
                    .when(search_active && interactive, |d| {
                        d.child(
                            div()
                                .id(("db-menu-empty-clear", pane_tag))
                                .cursor_pointer()
                                .px(px((12.0 * mm.scale).round()))
                                .py(px((5.0 * mm.scale).round()))
                                .rounded(px((5.0 * mm.scale).round()))
                                .bg(rgba(p.pill_bg_rgba))
                                .border_1()
                                .border_color(rgb(p.card_border))
                                .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                                .text_size(px(mm.search_font))
                                .text_color(rgb(p.text))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.clear_menu_search(cx);
                                    }),
                                )
                                .child(SharedString::from(labels.clear_search.clone())),
                        )
                    }),
            );
        } else {
            for (idx, entry) in pane.rows.iter().enumerate() {
                let row_id = pane_tag * 1000 + idx;
                let is_selected = interactive && selected_rel == Some(idx);
                let mut row = div()
                    .id(("db-menu-entry", row_id))
                    .w_full()
                    .h(px(mm.row_h))
                    .px(px(8.0))
                    .rounded(px(5.0))
                    .when(is_selected, |d| {
                        d.bg(rgba(p.btn_active_rgba))
                            .border_l_2()
                            .border_color(rgb(RENKU_BLUE_HEX))
                    })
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
                                    s.menu_selected_idx = 0;
                                    s.open_menu_folder(section, folder_name.clone(), None, cx);
                                });
                            });
                    }
                    let folder_icon = if let Some(ic) = &entry.icon {
                        img(ImageSource::Render(ic.clone()))
                            .w(px(mm.icon_size))
                            .h(px(mm.icon_size))
                            .flex_shrink_0()
                    } else {
                        img(deskbar_icon_image(
                            DeskbarIcon::Folder,
                            icon_u32,
                            HAIKU_GOLD_HEX,
                        ))
                        .w(px(mm.icon_size))
                        .h(px(mm.icon_size))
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
                                .text_size(px(mm.item_font))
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
                                        .text_size(px(mm.badge_font))
                                        .text_color(rgb(p.subtext))
                                        .child(SharedString::from(entry.child_count.to_string())),
                                )
                                .child(
                                    img(deskbar_icon_image(
                                        DeskbarIcon::ChevronRight,
                                        chevron_u32,
                                        p.subtext,
                                    ))
                                    .w(px(chevron_u32 as f32))
                                    .h(px(chevron_u32 as f32)),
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
                                .w(px(mm.icon_size))
                                .h(px(mm.icon_size))
                                .flex_shrink_0(),
                        );
                    }
                    row = row.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(mm.item_font))
                            .text_color(rgb(p.text))
                            .child(SharedString::from(entry.name.clone())),
                    );

                    if entry.pinnable {
                        let is_pinned = entry.is_pinned;
                        let mut pin_btn = div()
                            .id(("db-menu-pin", row_id))
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(rgba(if is_pinned {
                                rgb_alpha(RENKU_BLUE_HEX, 0.22)
                            } else {
                                0x0000_0000
                            }))
                            .text_size(px(mm.badge_font))
                            .text_color(rgb(if is_pinned {
                                p.pin_badge_fg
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
                                    m_pin.update(cx, |s, cx| {
                                        if is_pinned {
                                            let sig = bridge::inspect_app_path(&path_pin)
                                                .map(|(sig, _)| sig)
                                                .unwrap_or_default();
                                            if !s.pinned_store.unpin(&sig, &path_pin)
                                                && let Some(found) = s
                                                    .pinned_store
                                                    .apps()
                                                    .iter()
                                                    .find(|a| {
                                                        a.display_name
                                                            .eq_ignore_ascii_case(&name_pin)
                                                    })
                                                    .cloned()
                                            {
                                                s.pinned_store
                                                    .unpin(&found.signature, &found.path);
                                            }
                                            s.commit_pin_mutation(false, cx);
                                        } else if let Some((sig, nm)) =
                                            bridge::inspect_app_path(&path_pin)
                                        {
                                            s.pinned_store.pin(PinnedApp {
                                                signature: sig,
                                                path: path_pin.clone(),
                                                display_name: nm,
                                            });
                                            s.commit_pin_mutation(false, cx);
                                        }
                                    });
                                });
                        }
                        row = row.child(pin_btn);
                    }
                }

                list_col = list_col.child(row);
            }
        }

        let max_scroll = pane.max_scroll;
        let visible_rows = pane.visible_rows;
        let mut scroll_wrap = div()
            .id(("db-menu-scroll-body", pane_tag))
            .flex_1()
            .min_h_0()
            .w_full()
            .h_full()
            .flex()
            .flex_row()
            .items_stretch()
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
                        if s.menu_keyboard_active && visible_rows > 0 {
                            let end = next + visible_rows - 1;
                            s.menu_selected_idx = s.menu_selected_idx.clamp(next, end);
                        }
                        cx.notify();
                    }
                });
            });
        }

        if pane.total_entries > pane.visible_rows {
            let track_h = mm.menu_list_height(menu_h, pane.folder_title.is_some());
            let (top_frac, thumb_frac) = MenuMetrics::scrollbar_thumb_fractions(
                pane.total_entries,
                pane.visible_rows,
                pane.scroll_offset,
                track_h,
            );
            let bar_w = (7.0 * mm.scale).round().clamp(7.0, 10.0);
            let bar_r = (bar_w * 0.5).ceil();
            let travel_px = (track_h * (1.0 - thumb_frac)).max(1.0);
            let cur_offset = pane.scroll_offset;
            let page_step = pane.visible_rows.max(1);

            let mut top_track = div().w_full().h(relative(top_frac)).flex_shrink_0();
            let mut thumb = div()
                .id(("db-menu-scroll-thumb", pane_tag))
                .w_full()
                .h(relative(thumb_frac))
                .rounded(px(bar_r))
                .bg(rgb(p.subtext))
                .flex_shrink_0();
            let mut bottom_track = div().w_full().flex_1();

            if interactive {
                top_track = top_track.cursor_pointer().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.apply_menu_scroll_offset(
                            cur_offset.saturating_sub(page_step),
                            max_scroll,
                            visible_rows,
                            cx,
                        );
                    }),
                );
                thumb = thumb
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(p.text)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            let anchor_y: f32 = ev.position.y.into();
                            if anchor_y.is_finite() {
                                this.menu_scroll_drag = Some(MenuScrollDrag {
                                    anchor_y,
                                    anchor_offset: cur_offset,
                                    travel_px,
                                    max_scroll,
                                    visible_rows,
                                });
                            }
                        }),
                    );
                bottom_track = bottom_track.cursor_pointer().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.apply_menu_scroll_offset(
                            cur_offset.saturating_add(page_step),
                            max_scroll,
                            visible_rows,
                            cx,
                        );
                    }),
                );
            }

            scroll_wrap = scroll_wrap.child(
                div()
                    .id(("db-menu-scrollbar", pane_tag))
                    .w(px(bar_w))
                    .h_full()
                    .rounded(px(bar_r))
                    .bg(rgba(p.btn_hover_rgba))
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(top_track)
                    .child(thumb)
                    .child(bottom_track),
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
            mm,
            menu_w,
            menu_h,
            cur_pos,
            always_on_top,
            auto_hide,
            show_previews,
            menu_search,
            selected_idx,
            keyboard_active,
            tr_apps,
            tr_recent,
            tr_prefs,
            tr_pos,
            tr_search,
            tr_aot,
            tr_autohide,
            tr_prev,
            tr_deskbar_prefs,
            tr_about,
            tr_restart,
            tr_shutdown,
            pane_labels,
            pos_labels,
            active_pane,
            slide_render,
            request_next_frame,
        ) = self.model.update(cx, |st, _| {
            let p = st.palette();
            let mm = st.menu_metrics();
            let (menu_w, menu_h) = mm.renku_menu_size(st.screen.bounds.w, st.screen.bounds.h);
            let cur_pos = st.settings.position;
            let always_on_top = st.settings.always_on_top;
            let auto_hide = st.settings.auto_hide;
            let show_previews = st.settings.show_window_previews;
            let menu_search = st.menu_search.clone();
            let tr_apps = st.catalog.tr("Applications").to_string();
            let tr_recent = st.catalog.tr("Recent").to_string();
            let tr_prefs = st.catalog.tr("Preferences").to_string();
            let tr_pos = st.catalog.tr("Position").to_string();
            let tr_search = st.catalog.tr("Search apps…").to_string();
            let tr_aot = st.catalog.tr("Always on top").to_string();
            let tr_autohide = st.catalog.tr("Auto-hide Deskbar").to_string();
            let tr_prev = st.catalog.tr("Window previews").to_string();
            let tr_deskbar_prefs = st.catalog.tr("Deskbar Preferences…").to_string();
            let tr_about = st.catalog.tr("About RenkuOS").to_string();
            let tr_restart = st.catalog.tr("Restart").to_string();
            let tr_shutdown = st.catalog.tr("Shut Down").to_string();
            let pane_labels = MenuPaneLabels {
                pin_short: st.catalog.tr("Pin").to_string(),
                unpin_short: st.catalog.tr("Unpin").to_string(),
                empty_folder: st.catalog.tr("Empty folder").to_string(),
                empty_recent: st.catalog.tr("No recent items").to_string(),
                no_results: st.catalog.tr("No matches").to_string(),
                clear_search: st.catalog.tr("Clear Search").to_string(),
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
                if prepared.total_entries == 0 {
                    st.menu_selected_idx = 0;
                } else if st.menu_selected_idx >= prepared.total_entries {
                    st.menu_selected_idx = prepared.total_entries - 1;
                }
                active_pane = Some(prepared);

                let mut clear_slide = false;
                if let Some(anim) = st.menu_slide.as_ref() {
                    let u = anim.frozen_progress.unwrap_or_else(|| {
                        anim.started_at.elapsed().as_secs_f32() / MENU_SLIDE_DURATION_SECS
                    });
                    let pose = eval_menu_slide(anim.direction, u, mm.pane_width(menu_w));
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
            let selected_idx = st.menu_selected_idx;
            let keyboard_active = st.menu_keyboard_active;
            (
                p,
                mm,
                menu_w,
                menu_h,
                cur_pos,
                always_on_top,
                auto_hide,
                show_previews,
                menu_search,
                selected_idx,
                keyboard_active,
                tr_apps,
                tr_recent,
                tr_prefs,
                tr_pos,
                tr_search,
                tr_aot,
                tr_autohide,
                tr_prev,
                tr_deskbar_prefs,
                tr_about,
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

        let small_icon_u32 = mm.small_icon_size as u32;
        let icon_u32 = mm.icon_size as u32;

        let make_tab = |id: &'static str, label: String, tab: MenuSection| {
            let active = section == tab;
            let tab_bg = if active {
                rgb_alpha(RENKU_BLUE_HEX, 0.92)
            } else {
                p.btn_hover_rgba
            };
            let m = self.model.clone();
            div()
                .id(id)
                .cursor_pointer()
                .flex_grow(1.0)
                .h(px(mm.tab_h))
                .px(px(7.0))
                .rounded(px(5.0))
                .bg(rgba(tab_bg))
                .flex()
                .items_center()
                .justify_center()
                .whitespace_nowrap()
                .text_size(px(mm.tab_font))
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
                .animate_bg(
                    (ElementId::from(id), "bg"),
                    AnimColor::rgba(tab_bg),
                    Motion::ease_out(ms(DESKBAR_HIGHLIGHT_MS)),
                )
        };

        let tabs = div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .gap(px(4.0))
            .child(make_tab(
                "db-menu-tab-apps",
                tr_apps,
                MenuSection::Applications,
            ))
            .child(make_tab(
                "db-menu-tab-recent",
                tr_recent,
                MenuSection::Recent,
            ))
            .child(make_tab(
                "db-menu-tab-prefs",
                tr_prefs,
                MenuSection::Preferences,
            ))
            .child(make_tab(
                "db-menu-tab-pos",
                tr_pos,
                MenuSection::Position,
            ));

        let search_active = !menu_search.trim().is_empty();
        let mut body = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .py(px(6.0))
            .flex()
            .flex_col()
            .gap(px(5.0))
            .overflow_hidden();

        if section != MenuSection::Position {
            let caret_visible = self.search_caret.is_visible();
            let caret_h = mm.search_font + 2.0;
            let search_content = if menu_search.is_empty() {
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(
                        div()
                            .id("db-menu-search-caret")
                            .flex_shrink_0()
                            .w(px(1.5))
                            .h(px(caret_h))
                            .mr(px(2.0))
                            .when(caret_visible, |c| c.bg(rgb(p.text))),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(mm.search_font))
                            .text_color(rgb(p.subtext))
                            .child(SharedString::from(tr_search)),
                    )
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(mm.search_font))
                            .text_color(rgb(p.text))
                            .child(SharedString::from(menu_search.clone())),
                    )
                    .child(
                        div()
                            .id("db-menu-search-caret")
                            .flex_shrink_0()
                            .w(px(1.5))
                            .h(px(caret_h))
                            .ml(px(1.0))
                            .when(caret_visible, |c| c.bg(rgb(p.text))),
                    )
            };

            let mut search_bar = div()
                .id("db-menu-search-bar")
                .w_full()
                .h(px(mm.search_h))
                .px(px(8.0))
                .rounded(px(6.0))
                .bg(rgba(p.pill_bg_rgba))
                .border_1()
                .border_color(if search_active {
                    rgba(rgb_alpha(RENKU_BLUE_HEX, 0.85))
                } else {
                    rgba(p.pill_border_rgba)
                })
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .flex_shrink_0()
                .child(
                    img(deskbar_icon_image(
                        DeskbarIcon::Spotlight,
                        small_icon_u32,
                        p.subtext,
                    ))
                    .w(px(mm.small_icon_size))
                    .h(px(mm.small_icon_size))
                    .flex_shrink_0(),
                )
                .child(search_content);

            if search_active {
                let (clear_btn, clear_icon) = mm.search_clear_button_size();
                search_bar = search_bar.child(
                    div()
                        .id("db-menu-search-clear")
                        .cursor_pointer()
                        .w(px(clear_btn))
                        .h(px(clear_btn))
                        .rounded(px((4.0 * mm.scale).round()))
                        .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.clear_menu_search(cx);
                            }),
                        )
                        .child(
                            img(deskbar_icon_image(
                                DeskbarIcon::Close,
                                clear_icon as u32,
                                p.subtext,
                            ))
                            .w(px(clear_icon))
                            .h(px(clear_icon)),
                        ),
                );
            }
            body = body.child(search_bar);
        }

        if section == MenuSection::Position {
            let pos_card_w = mm.pos_card_width(menu_w);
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
                        .w(px(pos_card_w))
                        .h(px(mm.pos_card_h))
                        .px(px(9.0))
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
                            m.update(cx, |s, cx| {
                                let expanded = s.settings.expanded;
                                s.set_position(pos, expanded, cx);
                            });
                        })
                        .child(
                            img(deskbar_icon_image(
                                DeskbarIcon::PositionGlyph(pos),
                                icon_u32,
                                p.text,
                            ))
                            .w(px(mm.icon_size))
                            .h(px(mm.icon_size)),
                        )
                        .child(
                            div()
                                .text_size(px(mm.search_font))
                                .text_color(rgb(p.text))
                                .child(SharedString::from(label)),
                        ),
                );
            }
            body = body.child(pos_grid);

            let tog = mm.toggle_switch_metrics();
            let make_toggle =
                |id: &'static str, label: String, checked: bool, on_click: Box<dyn Fn(&mut App)>| {
                    let track_col = if checked { RENKU_BLUE_HEX } else { p.dim_icon };
                    div()
                        .id(id)
                        .cursor_pointer()
                        .w_full()
                        .h(px(mm.context_row_h))
                        .px(px(10.0))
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
                                .text_size(px(mm.item_font))
                                .text_color(rgb(p.text))
                                .child(SharedString::from(label)),
                        )
                        .child(
                            div()
                                .w(px(tog.track_w))
                                .h(px(tog.track_h))
                                .rounded(px(tog.track_h * 0.5))
                                .bg(rgb(track_col))
                                .flex()
                                .items_center()
                                .px(px(tog.pad))
                                .child(
                                    div()
                                        .w(px(tog.knob))
                                        .h(px(tog.knob))
                                        .rounded(px(tog.knob * 0.5))
                                        .bg(rgb(0xFFFFFF))
                                        .animated(
                                            (ElementId::from(id), "knob"),
                                            Motion::snappy(),
                                        )
                                        .offset_x(if checked {
                                            tog.active_offset_x
                                        } else {
                                            0.0
                                        }),
                                )
                                .animate_bg(
                                    (ElementId::from(id), "track"),
                                    track_col,
                                    Motion::ease_out(ms(DESKBAR_TOGGLE_MS)),
                                ),
                        )
                };

            let m_aot = self.model.clone();
            let m_ah = self.model.clone();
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
                    "db-tog-autohide",
                    tr_autohide,
                    auto_hide,
                    Box::new(move |cx| {
                        m_ah.update(cx, |s, cx| {
                            let next = !s.settings.auto_hide;
                            s.set_auto_hide(next, cx);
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
                .child(div().w_full().h(px(1.0)).my(px(2.0)).bg(rgb(p.divider)))
                .child(
                    div()
                        .id("db-open-prefs")
                        .cursor_pointer()
                        .w_full()
                        .h(px(mm.context_row_h))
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
                                .text_size(px(mm.item_font))
                                .text_color(rgb(p.text))
                                .child(SharedString::from(tr_deskbar_prefs)),
                        )
                        .child(
                            img(deskbar_icon_image(
                                DeskbarIcon::ChevronRight,
                                small_icon_u32,
                                p.subtext,
                            ))
                            .w(px(mm.small_icon_size))
                            .h(px(mm.small_icon_size)),
                        ),
                );
        } else if let Some(in_pane) = active_pane {
            let show_sel = (search_active || keyboard_active)
                && selected_idx >= in_pane.scroll_offset
                && selected_idx < in_pane.scroll_offset + in_pane.rows.len();
            let sel_rel = show_sel.then(|| selected_idx - in_pane.scroll_offset);
            let incoming_el = self.build_menu_pane(
                &in_pane,
                section,
                0,
                true,
                search_active,
                sel_rel,
                p,
                mm,
                menu_h,
                &pane_labels,
                cx,
            );
            if let Some((pose, out_pane)) = slide_render {
                let outgoing_el = self.build_menu_pane(
                    &out_pane,
                    section,
                    1,
                    false,
                    false,
                    None,
                    p,
                    mm,
                    menu_h,
                    &pane_labels,
                    cx,
                );
                body = body.child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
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

        // Bottom footer: About RenkuOS + Restart + Shut Down
        let footer = div()
            .w_full()
            .flex_shrink_0()
            .pt(px(7.0))
            .border_t_1()
            .border_color(rgb(p.footer_sep))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(4.0))
            .child(
                div()
                    .id("db-menu-about")
                    .cursor_pointer()
                    .px(px(6.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .on_mouse_down(MouseButton::Left, {
                        let m = self.model.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            m.update(cx, |s, cx| s.hide_popover(cx));
                            bridge::launch_path(ABOUT_SYSTEM_PATH);
                        }
                    })
                    .child(
                        img(deskbar_icon_image(
                            DeskbarIcon::RenkuLeaf,
                            small_icon_u32,
                            p.text,
                        ))
                        .w(px(mm.small_icon_size))
                        .h(px(mm.small_icon_size)),
                    )
                    .child(
                        div()
                            .text_size(px(mm.footer_font))
                            .text_color(rgb(p.text))
                            .whitespace_nowrap()
                            .child(SharedString::from(tr_about)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(3.0))
                    .child(
                        div()
                            .id("db-menu-restart")
                            .cursor_pointer()
                            .px(px(6.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .on_mouse_down(MouseButton::Left, {
                                let m = self.model.clone();
                                move |_, _, cx| {
                                    cx.stop_propagation();
                                    m.update(cx, |s, cx| s.hide_popover(cx));
                                    cx.background_executor()
                                        .spawn(async move {
                                            bridge::system_power(true);
                                        })
                                        .detach();
                                }
                            })
                            .child(
                                img(deskbar_icon_image(
                                    DeskbarIcon::Restart,
                                    small_icon_u32,
                                    p.text,
                                ))
                                .w(px(mm.small_icon_size))
                                .h(px(mm.small_icon_size)),
                            )
                            .child(
                                div()
                                    .text_size(px(mm.footer_font))
                                    .text_color(rgb(p.text))
                                    .whitespace_nowrap()
                                    .child(SharedString::from(tr_restart)),
                            ),
                    )
                    .child(
                        div()
                            .id("db-menu-shutdown")
                            .cursor_pointer()
                            .px(px(6.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .hover(|s| s.bg(rgba(rgb_alpha(RUBY_BADGE_HEX, 0.22))))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .on_mouse_down(MouseButton::Left, {
                                let m = self.model.clone();
                                move |_, _, cx| {
                                    cx.stop_propagation();
                                    m.update(cx, |s, cx| s.hide_popover(cx));
                                    cx.background_executor()
                                        .spawn(async move {
                                            bridge::system_power(false);
                                        })
                                        .detach();
                                }
                            })
                            .child(
                                img(deskbar_icon_image(
                                    DeskbarIcon::Power,
                                    small_icon_u32,
                                    RUBY_BADGE_HEX,
                                ))
                                .w(px(mm.small_icon_size))
                                .h(px(mm.small_icon_size)),
                            )
                            .child(
                                div()
                                    .text_size(px(mm.footer_font))
                                    .text_color(rgb(p.text))
                                    .whitespace_nowrap()
                                    .child(SharedString::from(tr_shutdown)),
                            ),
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

    fn render_clock_context_menu(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (p, mm, show_date, show_seconds, tr_time_prefs, tr_show_date, tr_show_secs, tr_db_prefs) = {
            let st = self.model.read(cx);
            (
                st.palette(),
                st.menu_metrics(),
                st.settings.show_date,
                st.settings.show_seconds,
                st.catalog.tr("Time Preferences…").to_string(),
                st.catalog.tr("Show date in clock").to_string(),
                st.catalog.tr("Show seconds").to_string(),
                st.catalog.tr("Deskbar Preferences…").to_string(),
            )
        };

        let make_item = |id: &'static str,
                         label: String,
                         checked: Option<bool>,
                         action: Box<dyn Fn(&mut App)>| {
            div()
                .id(id)
                .cursor_pointer()
                .w_full()
                .h(px(mm.context_row_h))
                .px(px(10.0))
                .rounded(px(5.0))
                .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    action(cx);
                })
                .child(
                    div()
                        .text_size(px(mm.item_font))
                        .text_color(rgb(p.text))
                        .child(SharedString::from(label)),
                )
                .when_some(checked, |d, on| {
                    let dot = mm.status_dot_size();
                    d.child(
                        div()
                            .w(px(dot))
                            .h(px(dot))
                            .rounded(px(dot * 0.5))
                            .bg(rgb(if on { RENKU_BLUE_HEX } else { p.dim_icon })),
                    )
                })
        };

        let m1 = self.model.clone();
        let m2 = self.model.clone();
        let m3 = self.model.clone();
        let m4 = self.model.clone();

        div()
            .id("db-clock-ctx-menu")
            .size_full()
            .p(px(8.0))
            .bg(rgb(p.popover_bg))
            .border_1()
            .border_color(rgb(p.popover_border))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(make_item(
                "db-clk-time-prefs",
                tr_time_prefs,
                None,
                Box::new(move |cx| {
                    m1.update(cx, |s, cx| s.hide_popover(cx));
                    bridge::launch_path(TIME_PREFS_PATH);
                }),
            ))
            .child(div().w_full().h(px(1.0)).my(px(3.0)).bg(rgb(p.footer_sep)))
            .child(make_item(
                "db-clk-show-date",
                tr_show_date,
                Some(show_date),
                Box::new(move |cx| {
                    m2.update(cx, |s, cx| {
                        s.settings.show_date = !s.settings.show_date;
                        s.save_settings();
                        s.last_tray_config = None;
                        s.sync_replicant_tray();
                        cx.notify();
                    });
                }),
            ))
            .child(make_item(
                "db-clk-show-secs",
                tr_show_secs,
                Some(show_seconds),
                Box::new(move |cx| {
                    m3.update(cx, |s, cx| {
                        s.settings.show_seconds = !s.settings.show_seconds;
                        s.save_settings();
                        s.last_tray_config = None;
                        s.sync_replicant_tray();
                        cx.notify();
                    });
                }),
            ))
            .child(div().w_full().h(px(1.0)).my(px(3.0)).bg(rgb(p.footer_sep)))
            .child(make_item(
                "db-clk-db-prefs",
                tr_db_prefs,
                None,
                Box::new(move |cx| {
                    m4.update(cx, |s, cx| s.hide_popover(cx));
                    bridge::launch_path(renku_deskbar::autostart::RENKU_DESKBAR_PREFS_PATH);
                }),
            ))
            .into_any_element()
    }

    fn render_overflow_apps(
        &self,
        items: Vec<RunningAppEntry>,
        anchor_local: ScreenRect,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        const MAX_VISIBLE_OVERFLOW: usize = 10;
        let total = items.len();
        let max_scroll = total.saturating_sub(MAX_VISIBLE_OVERFLOW);
        let (p, mm, total_pins, scroll, rows) = self.model.update(cx, |st, _| {
            let p = st.palette();
            let mm = st.menu_metrics();
            let total_pins = st.pinned_slots.len();
            let scroll = st.overflow_scroll.min(max_scroll);
            st.overflow_scroll = scroll;
            let rows: Vec<(usize, RunningAppEntry, Option<Arc<RenderImage>>)> = items
                .into_iter()
                .enumerate()
                .skip(scroll)
                .take(MAX_VISIBLE_OVERFLOW)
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
            (p, mm, total_pins, scroll, rows)
        });

        let mut list = div()
            .id("db-overflow-pop")
            .size_full()
            .p(px(8.0))
            .bg(rgb(p.popover_bg))
            .border_1()
            .border_color(rgb(p.popover_border))
            .flex()
            .flex_col()
            .gap(px(2.0))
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
                    m.update(cx, |s, cx| {
                        let cur = s.overflow_scroll.min(max_scroll);
                        let next = if dy < -0.1 {
                            (cur + 1).min(max_scroll)
                        } else if dy > 0.1 {
                            cur.saturating_sub(1)
                        } else {
                            cur
                        };
                        if next != cur {
                            s.overflow_scroll = next;
                            cx.notify();
                        }
                    });
                }
            });

        for (idx, app, icon_opt) in rows {
            let app_l = app.clone();
            let app_m = app.clone();
            let app_r = app.clone();
            let mut row = div()
                .id(("db-ov-row", idx))
                .cursor_pointer()
                .w_full()
                .h(px(mm.context_row_h))
                .px(px(8.0))
                .rounded(px(5.0))
                .bg(rgba(if app.active {
                    p.btn_active_rgba
                } else {
                    0x0000_0000
                }))
                .hover(|s| s.bg(rgba(p.btn_hover_rgba)))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .on_mouse_down(MouseButton::Left, {
                    let m = self.model.clone();
                    move |_, _, cx| {
                        cx.stop_propagation();
                        m.update(cx, |s, cx| {
                            s.handle_app_click(
                                PreviewAnchor {
                                    signature: app_l.signature.clone(),
                                    path: app_l.path.clone(),
                                    app_name: app_l.name.clone(),
                                    is_pinned: false,
                                    team_ids: app_l.team_ids.clone(),
                                    anchor_local,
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
                        m.update(cx, |s, cx| {
                            s.launch_new_window(&app_m.path, &app_m.signature, cx);
                        });
                    }
                })
                .on_mouse_down(MouseButton::Right, {
                    let m = self.model.clone();
                    move |_, _, cx| {
                        cx.stop_propagation();
                        m.update(cx, |s, cx| {
                            s.open_context_menu(
                                ContextMenuTarget {
                                    signature: app_r.signature.clone(),
                                    path: app_r.path.clone(),
                                    name: app_r.name.clone(),
                                    is_pinned: false,
                                    pinned_index: None,
                                    pinned_total: total_pins,
                                    running: true,
                                    team_ids: app_r.team_ids.clone(),
                                    anchor_local,
                                },
                                cx,
                            );
                        });
                    }
                });

            if let Some(ic) = icon_opt {
                row = row.child(
                    img(ImageSource::Render(ic))
                        .w(px(mm.icon_size))
                        .h(px(mm.icon_size))
                        .flex_shrink_0(),
                );
            } else {
                row = row.child(render_app_fallback_badge(&app.name, mm.icon_size));
            }
            row = row.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(mm.item_font))
                    .text_color(rgb(p.text))
                    .child(SharedString::from(app.name)),
            );
            list = list.child(row);
        }

        if max_scroll > 0 {
            let shown_end = (scroll + MAX_VISIBLE_OVERFLOW).min(total);
            list = list.child(
                div()
                    .w_full()
                    .pt(px(2.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(mm.badge_font))
                    .text_color(rgb(p.subtext))
                    .child(SharedString::from(format!(
                        "{}–{} / {}",
                        scroll + 1,
                        shown_end,
                        total
                    ))),
            );
        }

        list.into_any_element()
    }

    fn render_context_menu(
        &self,
        target: ContextMenuTarget,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let (p, mm, tr_open, tr_new, tr_pin, tr_earlier, tr_later, tr_quit) = {
            let st = self.model.read(cx);
            let pin = if target.is_pinned {
                st.catalog.tr("Unpin").to_string()
            } else {
                st.catalog.tr("Pin to Deskbar").to_string()
            };
            (
                st.palette(),
                st.menu_metrics(),
                st.catalog.tr("Open").to_string(),
                st.catalog.tr("New Window").to_string(),
                pin,
                st.catalog.tr("Move Earlier").to_string(),
                st.catalog.tr("Move Later").to_string(),
                st.catalog.tr("Quit").to_string(),
            )
        };

        let make_row =
            |id: &'static str, label: String, danger: bool, action: Box<dyn Fn(&mut App)>| {
                div()
                    .id(id)
                    .cursor_pointer()
                    .w_full()
                    .h(px(mm.row_h))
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
                    .text_size(px(mm.item_font))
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
                    .text_size(px(mm.item_font))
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
                m2.update(cx, |s, cx| {
                    s.launch_new_window(&t2.path, &t2.signature, cx);
                });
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

        let (mode, bar_pos, open_elapsed, popover_bg, want_os_focus) = {
            let st = self.model.read(cx);
            (
                st.popover.clone(),
                st.settings.position,
                st.popover_opened_at.elapsed().as_secs_f32(),
                st.palette().popover_bg,
                st.popover_wants_os_focus(),
            )
        };

        let is_hidden = matches!(mode, PopoverMode::Hidden);
        let search_visible = is_renku_menu_search_visible(&mode);
        if search_visible && !self.was_search_visible {
            self.search_caret.reset();
        }
        self.was_search_visible = search_visible;
        if !search_visible {
            self.menu_scroll_drag = None;
        }
        self.search_caret.ensure(search_visible, cx);

        if !is_hidden && !self.focus_handle.is_focused(window) {
            window.focus(&self.focus_handle, cx);
            if want_os_focus {
                // Activate native Window 1 once visible (after pending_reveal completes)
                // and keep DeskbarModel::popover_focusable synchronized (M-NEW-2).
                self.model.update(cx, |st, _| {
                    if bridge::set_popover_focusable(true) {
                        st.popover_focusable = true;
                    }
                });
            }
        }
        let open_pose = if is_hidden || cx.reduce_motion() {
            eval_popover_open_anim(1.0, bar_pos)
        } else {
            let pose = eval_popover_open_anim(open_elapsed, bar_pos);
            if !pose.finished {
                window.request_animation_frame();
            }
            pose
        };

        let content: gpui::AnyElement = match mode {
            PopoverMode::Hidden => div().size_full().into_any_element(),
            PopoverMode::WindowPreview(c) => self.render_window_preview(c, cx),
            PopoverMode::AppTooltip { name, .. } => self.render_app_tooltip(name, cx),
            PopoverMode::RenkuMenu {
                section,
                anchor_local,
            } => self.render_renku_menu(section, anchor_local, window, cx),
            PopoverMode::AppContext(target) => self.render_context_menu(target, cx),
            PopoverMode::ClockContext => self.render_clock_context_menu(cx),
            PopoverMode::OverflowApps {
                items,
                anchor_local,
            } => self.render_overflow_apps(items, anchor_local, cx),
        };

        let body = if open_pose.finished {
            content
        } else {
            div()
                .relative()
                .left(px(open_pose.offset_x))
                .top(px(open_pose.offset_y))
                .size_full()
                .opacity(open_pose.opacity)
                .child(content)
                .into_any_element()
        };

        div()
            .id("db-popover-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .when(!is_hidden, |d| d.bg(rgb(popover_bg)))
            .overflow_hidden()
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                let Some(drag) = this.menu_scroll_drag else {
                    return;
                };
                if ev.pressed_button != Some(MouseButton::Left) {
                    this.menu_scroll_drag = None;
                    return;
                }
                let mouse_y: f32 = ev.position.y.into();
                if !mouse_y.is_finite()
                    || !drag.travel_px.is_finite()
                    || drag.max_scroll == 0
                    || drag.travel_px <= 1.0
                {
                    return;
                }
                let dy = mouse_y - drag.anchor_y;
                let scaled = ((dy / drag.travel_px) * (drag.max_scroll as f32)).round();
                let delta = if scaled.is_finite() {
                    scaled.clamp(isize::MIN as f32, isize::MAX as f32) as isize
                } else {
                    0
                };
                let next = drag
                    .anchor_offset
                    .saturating_add_signed(delta)
                    .min(drag.max_scroll);
                this.apply_menu_scroll_offset(next, drag.max_scroll, drag.visible_rows, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.menu_scroll_drag = None;
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.menu_scroll_drag = None;
                }),
            )
            .on_key_down(cx.listener(Self::on_key_down))
            .child(body)
    }
}
