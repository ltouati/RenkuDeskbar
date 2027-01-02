// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! RenkuOS Deskbar App Menu model: scans native Haiku/RenkuOS Deskbar menu
//! directories (`Applications`, `Preferences`), deduplicates user/system entries,
//! and provides structured navigation sections.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::PathBuf;

/// Maximum folder nesting depth scanned in Deskbar menu trees.
const MAX_MENU_DEPTH: usize = 6;
/// Global cap on total accepted menu entries scanned to bound UI-thread memory.
const MAX_MENU_ENTRIES: usize = 2000;
/// Global cap on total filesystem directory entries inspected (including hidden
/// files, broken symlinks, and non-executables) so huge noisy directories cannot
/// stall the UI thread.
const MAX_INSPECTED_ENTRIES: usize = 8192;

/// Duration of the horizontal folder drill-down slide transition (seconds).
pub const MENU_SLIDE_DURATION_SECS: f32 = 0.18;

/// Scaled toggle-switch track and knob geometry derived from [`MenuMetrics`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToggleSwitchMetrics {
    pub track_w: f32,
    pub track_h: f32,
    pub pad: f32,
    pub knob: f32,
    pub active_offset_x: f32,
}

/// Dynamic typography and geometry metrics for RenkuDeskbar menus and popovers,
/// derived from the live system plain/menu font size (`be_plain_font->Size()`,
/// which `app_server` scales automatically on HiDPI displays — e.g. `12 px` at
/// 1x, `18 px` at 1.5x, `24 px` at 2x).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MenuMetrics {
    pub scale: f32,
    pub item_font: f32,
    pub heading_font: f32,
    pub tab_font: f32,
    pub search_font: f32,
    pub footer_font: f32,
    pub badge_font: f32,
    pub row_h: f32,
    pub context_row_h: f32,
    pub tab_h: f32,
    pub search_h: f32,
    pub pos_card_h: f32,
    pub icon_size: f32,
    pub small_icon_size: f32,
}

impl MenuMetrics {
    /// Computes menu typography and geometry from the live system font size.
    /// Non-finite values fall back to `12.0 px`; finite values clamp to `10..=24 px`.
    pub fn from_font_size(font_size: f32) -> Self {
        let fs = if font_size.is_finite() {
            font_size.clamp(10.0, 24.0)
        } else {
            12.0
        };
        let scale = (fs / 12.0).max(1.0);
        Self {
            scale,
            item_font: fs,
            heading_font: if (scale - 1.0).abs() < 0.01 {
                fs + 0.5
            } else {
                (fs + 0.5 * scale).round()
            },
            tab_font: (fs * 0.92).round().max(11.0),
            search_font: if (scale - 1.0).abs() < 0.01 {
                11.5
            } else {
                (fs * 0.96).round().max(11.5)
            },
            footer_font: (fs * 0.92).round().max(11.0),
            badge_font: (fs * 0.85).round().max(10.0),
            row_h: (fs + 16.0 * scale).round().max(24.0),
            context_row_h: (30.0 * scale).round(),
            tab_h: (26.0 * scale).round(),
            search_h: (28.0 * scale).round(),
            pos_card_h: (38.0 * scale).round(),
            icon_size: (18.0 * scale).round().clamp(18.0, 32.0),
            small_icon_size: (13.0 * scale).round().clamp(13.0, 22.0),
        }
    }

    /// Computes `(width, height)` for the main Renku menu popover, clamped to
    /// remain comfortably inside the active screen viewport.
    pub fn renku_menu_size(&self, screen_w: f32, screen_h: f32) -> (f32, f32) {
        let max_w = if screen_w.is_finite() && screen_w > 352.0 {
            screen_w - 32.0
        } else {
            320.0
        };
        let max_h = if screen_h.is_finite() && screen_h > 400.0 {
            screen_h - 80.0
        } else {
            320.0
        };
        let w = (380.0 * self.scale).round().clamp(320.0, max_w);
        let h = (464.0 * self.scale).round().clamp(320.0, max_h);
        (w, h)
    }

    /// Inner scrollable pane width for horizontal folder drill-down slides.
    pub fn pane_width(&self, menu_w: f32) -> f32 {
        (menu_w - 22.0).max(280.0)
    }

    /// Available vertical height for the scrollable menu list inside a Renku menu
    /// popover of total height `menu_h`, accounting for outer padding/borders,
    /// tabs, search bar, footer, and optional folder back-header.
    pub fn menu_list_height(&self, menu_h: f32, has_folder_header: bool) -> f32 {
        let footer_h = 16.0 + (self.footer_font * 1.45).max(self.small_icon_size);
        let chrome_h = 22.0 + self.tab_h + 17.0 + self.search_h + footer_h;
        let folder_h = if has_folder_header {
            self.row_h + 9.0
        } else {
            0.0
        };
        (menu_h - chrome_h - folder_h).max(self.row_h)
    }

    /// Number of complete rows that fit inside the Renku menu list viewport
    /// (rows of height `self.row_h` separated by `2px` gaps).
    pub fn visible_menu_rows(&self, menu_h: f32, has_folder_header: bool) -> usize {
        let list_h = self.menu_list_height(menu_h, has_folder_header);
        let pitch = self.row_h + 2.0;
        (((list_h + 2.0) / pitch).floor() as usize).max(1)
    }

    /// Computes proportional `(top_frac, height_frac)` in `0.0..=1.0` for a
    /// full-height scrollbar track so the thumb starts flush at `0.0` when
    /// `scroll_offset == 0` and reaches `1.0` when `scroll_offset == max_scroll`.
    pub fn scrollbar_thumb_fractions(
        total_entries: usize,
        visible_rows: usize,
        scroll_offset: usize,
        track_h: f32,
    ) -> (f32, f32) {
        if total_entries == 0 || visible_rows >= total_entries {
            return (0.0, 1.0);
        }
        let min_thumb_frac = if track_h.is_finite() && track_h > 28.0 {
            (28.0 / track_h).min(1.0)
        } else {
            0.25
        };
        let thumb_frac =
            (visible_rows as f32 / total_entries as f32).clamp(min_thumb_frac, 1.0);
        let max_scroll = total_entries - visible_rows;
        let frac = (scroll_offset.min(max_scroll) as f32) / (max_scroll as f32);
        let top_frac = frac * (1.0 - thumb_frac);
        (top_frac, thumb_frac)
    }

    /// Two-column position card width inside the Position tab.
    pub fn pos_card_width(&self, menu_w: f32) -> f32 {
        // Account for 10px horizontal padding + 1px border on each side (22px total)
        // plus the 6px inter-column gap so 2 cards fit cleanly without wrapping.
        ((menu_w - 22.0 - 6.0) * 0.5).floor().max(120.0)
    }

    /// Popover dimensions for the clock right-click context menu.
    pub fn clock_menu_size(&self) -> (f32, f32) {
        ((264.0 * self.scale).round(), (166.0 * self.scale).round())
    }

    /// Popover dimensions for an app right-click context menu.
    pub fn app_context_menu_size(&self, rows: usize) -> (f32, f32) {
        let w = (204.0 * self.scale).round();
        let h = (rows as f32 * self.context_row_h + (44.0 * self.scale).round())
            .clamp((136.0 * self.scale).round(), (260.0 * self.scale).round());
        (w, h)
    }

    /// Popover dimensions for the overflow running-apps popover.
    pub fn overflow_menu_size(&self, rows: usize, has_scroll: bool) -> (f32, f32) {
        let w = (236.0 * self.scale).round();
        let extra = if has_scroll {
            (40.0 * self.scale).round()
        } else {
            (22.0 * self.scale).round()
        };
        let h = (rows as f32 * (self.context_row_h + 2.0) + extra)
            .clamp((56.0 * self.scale).round(), (362.0 * self.scale).round());
        (w, h)
    }

    /// Scaled `(button_dim, icon_dim)` for the preview card close `×` button.
    pub fn preview_close_button_size(&self) -> (f32, f32) {
        let btn = (16.0 * self.scale).round().clamp(16.0, 26.0);
        let icon = (10.0 * self.scale).round().clamp(10.0, 16.0);
        (btn, icon)
    }

    /// Scaled `(button_dim, icon_dim)` for the preview footer pagination buttons.
    pub fn preview_page_button_size(&self) -> (f32, f32) {
        let btn = (22.0 * self.scale).round().clamp(22.0, 36.0);
        let icon = (12.0 * self.scale).round().clamp(12.0, 20.0);
        (btn, icon)
    }

    /// Scaled `(button_dim, icon_dim)` for the RenkuMenu search clear `×` button.
    pub fn search_clear_button_size(&self) -> (f32, f32) {
        let btn = (16.0 * self.scale).round().clamp(16.0, 28.0);
        let icon = (10.0 * self.scale).round().clamp(10.0, 16.0);
        (btn, icon)
    }

    /// Scaled toggle-switch track, padding, knob, and active offset geometry.
    pub fn toggle_switch_metrics(&self) -> ToggleSwitchMetrics {
        let pad = (2.0 * self.scale).round().clamp(2.0, 4.0);
        let knob = (12.0 * self.scale).round().clamp(12.0, 20.0);
        let track_h = knob + 2.0 * pad;
        let track_w = (30.0 * self.scale).round().clamp(30.0, 50.0);
        let active_offset_x = (track_w - knob - 2.0 * pad).max(0.0);
        ToggleSwitchMetrics {
            track_w,
            track_h,
            pad,
            knob,
            active_offset_x,
        }
    }

    /// Scaled status indicator dot diameter (e.g., clock menu checkmarks).
    pub fn status_dot_size(&self) -> f32 {
        (8.0 * self.scale).round().clamp(8.0, 14.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuSection {
    Applications,
    Recent,
    Preferences,
    Position,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecentCategory {
    Application,
    Document,
    Folder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentItem {
    pub name: String,
    pub path: String,
    pub category: RecentCategory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuAppEntry {
    pub name: String,
    pub path: String,
    pub is_preference: bool,
    pub is_folder: bool,
    pub children: Vec<MenuAppEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuSlideDirection {
    /// Opening a folder: parent list slides left out (`0 -> -w`), folder slides left in (`+w -> 0`).
    ForwardLeft,
    /// Navigating back: folder slides right out (`0 -> +w`), parent list slides right in (`-w -> 0`).
    BackRight,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MenuSlidePose {
    pub outgoing_x: f32,
    pub incoming_x: f32,
    pub outgoing_alpha: f32,
    pub incoming_alpha: f32,
    pub finished: bool,
}

/// Evaluates an `EaseOutCubic` horizontal slide pose at normalized progress `u`
/// in `0.0..=1.0` for a menu viewport of logical width `pane_w`.
pub fn eval_menu_slide(direction: MenuSlideDirection, u: f32, pane_w: f32) -> MenuSlidePose {
    if !u.is_finite() || !pane_w.is_finite() || pane_w <= 0.0 {
        return MenuSlidePose {
            outgoing_x: 0.0,
            incoming_x: 0.0,
            outgoing_alpha: 0.0,
            incoming_alpha: 1.0,
            finished: true,
        };
    }
    let clamped = u.clamp(0.0, 1.0);
    let finished = clamped >= 1.0;
    let eased = if finished {
        1.0
    } else {
        let inv = 1.0 - clamped;
        1.0 - inv * inv * inv
    };
    let (outgoing_x, incoming_x) = match direction {
        MenuSlideDirection::ForwardLeft => (-pane_w * eased, pane_w * (1.0 - eased)),
        MenuSlideDirection::BackRight => (pane_w * eased, -pane_w * (1.0 - eased)),
    };
    MenuSlidePose {
        outgoing_x,
        incoming_x,
        outgoing_alpha: 1.0 - 0.65 * eased,
        incoming_alpha: 0.35 + 0.65 * eased,
        finished,
    }
}

/// Resolves the active folder slice for a breadcrumb `folder_stack` (e.g.
/// `["Linux"]` or `["Linux", "Sub"]`), returning `None` if any segment is missing.
pub fn resolve_folder_entries<'a>(
    root: &'a [MenuAppEntry],
    folder_stack: &[String],
) -> Option<&'a [MenuAppEntry]> {
    let mut current = root;
    for seg in folder_stack {
        let folder = current
            .iter()
            .find(|e| e.is_folder && e.name.eq_ignore_ascii_case(seg))?;
        current = &folder.children;
    }
    Some(current)
}

/// Tracks hierarchical folder drill-down state and per-level scroll positions
/// inside the RenkuOS App Menu (`Applications` / `Preferences`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MenuFolderNav {
    folder_stack: Vec<String>,
    scroll_stack: Vec<usize>,
    scroll_offset: usize,
}

impl MenuFolderNav {
    pub fn reset(&mut self) {
        self.folder_stack.clear();
        self.scroll_stack.clear();
        self.scroll_offset = 0;
    }

    pub fn current_folder(&self) -> Option<&str> {
        self.folder_stack.last().map(String::as_str)
    }

    pub fn is_at_root(&self) -> bool {
        self.folder_stack.is_empty()
    }

    pub fn scroll_offset(&self) -> usize {
        self.scroll_offset
    }

    pub fn set_scroll_offset(&mut self, offset: usize) {
        self.scroll_offset = offset;
    }

    pub fn enter_folder(&mut self, name: String) {
        self.scroll_stack.push(self.scroll_offset);
        self.folder_stack.push(name);
        self.scroll_offset = 0;
    }

    pub fn go_back(&mut self) -> bool {
        if self.folder_stack.pop().is_none() {
            return false;
        }
        self.scroll_offset = self.scroll_stack.pop().unwrap_or(0);
        true
    }

    pub fn resolve<'a>(&self, root: &'a [MenuAppEntry]) -> &'a [MenuAppEntry] {
        if self.folder_stack.is_empty() {
            root
        } else {
            resolve_folder_entries(root, &self.folder_stack).unwrap_or(&[])
        }
    }
}

/// Returns `true` for control characters or Unicode bidirectional override/isolate
/// characters that must be stripped or rejected from untrusted filenames and UI inputs.
pub fn is_unsafe_ui_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

fn sanitize_menu_name(raw: &str) -> String {
    raw.chars().filter(|&c| !is_unsafe_ui_char(c)).collect()
}

fn is_executable_file(path: &std::path::Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

struct ScanState {
    visited: HashSet<PathBuf>,
    budget: usize,
    inspect_budget: usize,
    excluded_fallback_targets: HashSet<PathBuf>,
}

impl ScanState {
    fn new() -> Self {
        Self {
            visited: HashSet::new(),
            budget: MAX_MENU_ENTRIES,
            inspect_budget: MAX_INSPECTED_ENTRIES,
            excluded_fallback_targets: HashSet::new(),
        }
    }
}

fn collect_canonical_targets(entries: &[MenuAppEntry], out: &mut HashSet<PathBuf>) {
    for entry in entries {
        if entry.is_folder {
            collect_canonical_targets(&entry.children, out);
        } else if let Ok(canon) = fs::canonicalize(&entry.path) {
            out.insert(canon);
        } else {
            out.insert(PathBuf::from(&entry.path));
        }
    }
}

fn scan_level(
    menu_dirs: &[PathBuf],
    flat_fallback_dirs: &[PathBuf],
    is_preference: bool,
    depth: usize,
    state: &mut ScanState,
) -> Vec<MenuAppEntry> {
    if state.budget == 0 || state.inspect_budget == 0 {
        return Vec::new();
    }
    let mut folders: BTreeMap<String, (String, PathBuf, Vec<PathBuf>)> = BTreeMap::new();
    let mut apps: BTreeMap<String, MenuAppEntry> = BTreeMap::new();
    let mut seen_targets: HashSet<PathBuf> = HashSet::new();

    for dir in menu_dirs {
        if state.budget == 0 || state.inspect_budget == 0 {
            break;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if state.budget == 0 || state.inspect_budget == 0 {
                break;
            }
            state.inspect_budget -= 1;
            let path = entry.path();
            let Some(raw_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let name = sanitize_menu_name(raw_name);
            if raw_name.starts_with('.') || name.is_empty() || name.starts_with('.') {
                continue;
            }
            // Skip broken symlinks cleanly rather than surfacing dead entries
            let Ok(target) = fs::canonicalize(&path) else {
                continue;
            };
            let key = name.to_ascii_lowercase();
            if target.is_dir() {
                if depth < MAX_MENU_DEPTH {
                    let is_new = !folders.contains_key(&key);
                    if is_new && state.budget == 0 {
                        break;
                    }
                    // Later overlay folder replaces any earlier app with the same name
                    apps.remove(&key);
                    if is_new {
                        state.budget -= 1;
                    }
                    let slot = folders
                        .entry(key)
                        .or_insert_with(|| (name.clone(), path.clone(), Vec::new()));
                    slot.0 = name;
                    slot.1 = path;
                    if !slot.2.contains(&target) {
                        slot.2.push(target);
                    }
                }
            } else if target.is_file() {
                let is_new = !apps.contains_key(&key);
                if is_new && state.budget == 0 {
                    break;
                }
                // Later overlay app replaces any earlier folder with the same name
                folders.remove(&key);
                if is_new {
                    state.budget -= 1;
                }
                seen_targets.insert(target.clone());
                apps.insert(
                    key,
                    MenuAppEntry {
                        name,
                        path: target.to_string_lossy().into_owned(),
                        is_preference,
                        is_folder: false,
                        children: Vec::new(),
                    },
                );
            }
        }
    }

    // Flat fallback directories (e.g. `/boot/system/apps`) contribute only direct
    // executables not already linked under any display name in `menu_dirs` or
    // another top-level Deskbar category (`Desktop applets`, `Demos`, `Preferences`).
    for dir in flat_fallback_dirs {
        if state.budget == 0 || state.inspect_budget == 0 {
            break;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if state.budget == 0 || state.inspect_budget == 0 {
                break;
            }
            state.inspect_budget -= 1;
            let path = entry.path();
            let Some(raw_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let name = sanitize_menu_name(raw_name);
            if raw_name.starts_with('.') || name.is_empty() || name.starts_with('.') {
                continue;
            }
            let Ok(target) = fs::canonicalize(&path) else {
                continue;
            };
            if !is_executable_file(&target) {
                continue;
            }
            if seen_targets.contains(&target) || state.excluded_fallback_targets.contains(&target) {
                continue;
            }
            let key = name.to_ascii_lowercase();
            if !folders.contains_key(&key) && !apps.contains_key(&key) {
                if state.budget == 0 {
                    break;
                }
                state.budget -= 1;
                seen_targets.insert(target.clone());
                apps.insert(
                    key,
                    MenuAppEntry {
                        name,
                        path: target.to_string_lossy().into_owned(),
                        is_preference,
                        is_folder: false,
                        children: Vec::new(),
                    },
                );
            }
        }
    }

    let mut result = Vec::with_capacity(folders.len() + apps.len());
    // Folders first (alphabetically), then applications (alphabetically), so
    // folders like `Linux` are immediately discoverable at the top of the menu.
    // Non-backtracking `visited` prevents exponential symlink DAG traversal.
    for (_key, (name, display_path, sub_dirs)) in folders {
        let mut child_dirs = Vec::new();
        for sd in sub_dirs {
            if state.visited.insert(sd.clone()) {
                child_dirs.push(sd);
            }
        }
        let children = if child_dirs.is_empty() || state.budget == 0 || state.inspect_budget == 0 {
            Vec::new()
        } else {
            scan_level(&child_dirs, &[], is_preference, depth + 1, state)
        };
        result.push(MenuAppEntry {
            name,
            path: display_path.to_string_lossy().into_owned(),
            is_preference,
            is_folder: true,
            children,
        });
    }
    result.extend(apps.into_values());
    result
}

/// Scans Deskbar menu overlay directories recursively (merging matching folders
/// such as `Linux` across system and user layers) plus optional flat fallback
/// executable directories, sharing caller-owned `ScanState`.
fn scan_menu_tree_with_state(
    menu_dirs: &[PathBuf],
    flat_fallback_dirs: &[PathBuf],
    is_preference: bool,
    start_depth: usize,
    state: &mut ScanState,
) -> Vec<MenuAppEntry> {
    for d in menu_dirs {
        if let Ok(canon) = fs::canonicalize(d) {
            state.visited.insert(canon);
        }
    }
    scan_level(menu_dirs, flat_fallback_dirs, is_preference, start_depth, state)
}

/// Scans Deskbar menu overlay directories recursively (merging matching folders
/// such as `Linux` across system and user layers) plus optional flat fallback
/// executable directories.
pub fn scan_menu_tree(
    menu_dirs: &[PathBuf],
    flat_fallback_dirs: &[PathBuf],
    is_preference: bool,
) -> Vec<MenuAppEntry> {
    let mut state = ScanState::new();
    scan_menu_tree_with_state(menu_dirs, flat_fallback_dirs, is_preference, 0, &mut state)
}

/// Scans Deskbar menu directories in priority order (later dirs win on duplicate
/// display names, matching Haiku's system + user overlay convention) and returns
/// alphabetically sorted entries (folders first, then apps).
pub fn scan_menu_dirs(dirs: &[PathBuf], is_preference: bool) -> Vec<MenuAppEntry> {
    scan_menu_tree(dirs, &[], is_preference)
}

/// Recursively collects and filters entries across Applications, Preferences,
/// and Recent items for instant type-to-filter search in the Renku Menu.
/// Ranks prefix matches ahead of substring matches and deduplicates by path.
pub fn filter_menu_entries(
    apps: &[MenuAppEntry],
    prefs: &[MenuAppEntry],
    recent: &[RecentItem],
    query: &str,
    max_results: usize,
) -> Vec<MenuAppEntry> {
    let q: String = query
        .trim()
        .chars()
        .filter(|&c| !is_unsafe_ui_char(c))
        .take(128)
        .collect::<String>()
        .to_ascii_lowercase();
    if q.is_empty() || max_results == 0 {
        return Vec::new();
    }

    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut prefix_hits: Vec<MenuAppEntry> = Vec::new();
    let mut substr_hits: Vec<MenuAppEntry> = Vec::new();

    fn walk(
        entries: &[MenuAppEntry],
        q: &str,
        seen: &mut HashSet<String>,
        prefix: &mut Vec<MenuAppEntry>,
        substr: &mut Vec<MenuAppEntry>,
    ) {
        for e in entries {
            if e.is_folder {
                walk(&e.children, q, seen, prefix, substr);
                continue;
            }
            let lower = e.name.to_ascii_lowercase();
            if lower.contains(q) && seen.insert(e.path.clone()) {
                if lower.starts_with(q) {
                    prefix.push(e.clone());
                } else {
                    substr.push(e.clone());
                }
            }
        }
    }

    walk(apps, &q, &mut seen_paths, &mut prefix_hits, &mut substr_hits);
    walk(prefs, &q, &mut seen_paths, &mut prefix_hits, &mut substr_hits);

    for r in recent {
        let lower = r.name.to_ascii_lowercase();
        if lower.contains(&q) && seen_paths.insert(r.path.clone()) {
            let entry = MenuAppEntry {
                name: r.name.clone(),
                path: r.path.clone(),
                is_preference: false,
                is_folder: false,
                children: Vec::new(),
            };
            if lower.starts_with(&q) {
                prefix_hits.push(entry);
            } else {
                substr_hits.push(entry);
            }
        }
    }

    prefix_hits.sort_by_key(|a| a.name.to_ascii_lowercase());
    substr_hits.sort_by_key(|a| a.name.to_ascii_lowercase());
    prefix_hits.extend(substr_hits);
    prefix_hits.truncate(max_results);
    prefix_hits
}

fn scan_haiku_menu_extras_with_state(
    applet_dirs: &[PathBuf],
    demo_dirs: &[PathBuf],
    user_menu_root: &std::path::Path,
    state: &mut ScanState,
) -> Vec<MenuAppEntry> {
    if state.budget == 0 || state.inspect_budget == 0 {
        return Vec::new();
    }
    if let Ok(canon_root) = fs::canonicalize(user_menu_root) {
        state.visited.insert(canon_root);
    }

    let mut extras = Vec::new();
    let applets = scan_menu_tree_with_state(applet_dirs, &[], false, 1, state);
    if !applets.is_empty() && state.budget > 0 {
        state.budget = state.budget.saturating_sub(1);
        extras.push(MenuAppEntry {
            name: "Desktop applets".to_string(),
            path: applet_dirs
                .first()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            is_preference: false,
            is_folder: true,
            children: applets,
        });
    }
    let demos = scan_menu_tree_with_state(demo_dirs, &[], false, 1, state);
    if !demos.is_empty() && state.budget > 0 {
        state.budget = state.budget.saturating_sub(1);
        extras.push(MenuAppEntry {
            name: "Demos".to_string(),
            path: demo_dirs
                .first()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            is_preference: false,
            is_folder: true,
            children: demos,
        });
    }

    // Custom user items directly in ~/config/settings/deskbar/menu/ (excluding
    // the standard top-level category directories so nothing duplicates),
    // strictly sharing the global visited/budget/inspect_budget bounds (SEC-H1).
    if state.budget > 0
        && state.inspect_budget > 0
        && let Ok(entries) = fs::read_dir(user_menu_root)
    {
        let mut custom_map: BTreeMap<String, MenuAppEntry> = BTreeMap::new();
        for entry in entries.flatten().take(256) {
            if state.budget == 0 || state.inspect_budget == 0 {
                break;
            }
            state.inspect_budget -= 1;
            let path = entry.path();
            let Some(raw_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let name = sanitize_menu_name(raw_name);
            if raw_name.starts_with('.') || name.is_empty() || name.starts_with('.') {
                continue;
            }
            let key = name.to_ascii_lowercase();
            if matches!(
                key.as_str(),
                "applications" | "preferences" | "desktop applets" | "demos"
            ) {
                continue;
            }
            if custom_map.contains_key(&key) {
                continue;
            }
            let Ok(target) = fs::canonicalize(&path) else {
                continue;
            };
            if target.is_dir() {
                if !state.visited.insert(target.clone()) {
                    continue;
                }
                state.budget -= 1;
                let children = scan_level(std::slice::from_ref(&target), &[], false, 1, state);
                custom_map.insert(
                    key,
                    MenuAppEntry {
                        name,
                        path: path.to_string_lossy().into_owned(),
                        is_preference: false,
                        is_folder: true,
                        children,
                    },
                );
            } else if target.is_file() {
                state.budget -= 1;
                custom_map.insert(
                    key,
                    MenuAppEntry {
                        name,
                        path: target.to_string_lossy().into_owned(),
                        is_preference: false,
                        is_folder: false,
                        children: Vec::new(),
                    },
                );
            }
        }
        let mut custom: Vec<MenuAppEntry> = custom_map.into_values().collect();
        custom.sort_by(|a, b| {
            b.is_folder
                .cmp(&a.is_folder)
                .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
        });
        extras.extend(custom);
    }
    extras
}

/// Scans standard Haiku Deskbar parity folders (`Desktop applets`, `Demos`) and
/// custom user entries placed directly in `~/config/settings/deskbar/menu/`.
pub fn scan_haiku_menu_extras(
    applet_dirs: &[PathBuf],
    demo_dirs: &[PathBuf],
    user_menu_root: &std::path::Path,
) -> Vec<MenuAppEntry> {
    let mut state = ScanState::new();
    scan_haiku_menu_extras_with_state(applet_dirs, demo_dirs, user_menu_root, &mut state)
}

pub fn load_system_applications() -> Vec<MenuAppEntry> {
    let home = renku_kit::user_home_dir("/boot/home");
    let menu_dirs = vec![
        PathBuf::from("/boot/system/data/deskbar/menu/Applications"),
        home.join("config/data/deskbar/menu/Applications"),
        home.join("config/non-packaged/data/deskbar/menu/Applications"),
        home.join("config/settings/deskbar/menu/Applications"),
    ];
    let fallback_dirs = vec![
        PathBuf::from("/boot/system/apps"),
        home.join("config/apps"),
    ];
    let applet_dirs = vec![
        PathBuf::from("/boot/system/data/deskbar/menu/Desktop applets"),
        home.join("config/data/deskbar/menu/Desktop applets"),
        home.join("config/non-packaged/data/deskbar/menu/Desktop applets"),
        home.join("config/settings/deskbar/menu/Desktop applets"),
    ];
    let demo_dirs = vec![
        PathBuf::from("/boot/system/data/deskbar/menu/Demos"),
        home.join("config/data/deskbar/menu/Demos"),
        home.join("config/non-packaged/data/deskbar/menu/Demos"),
        home.join("config/settings/deskbar/menu/Demos"),
    ];
    let mut state = ScanState::new();

    // Scan Desktop applets, Demos, and Preferences first so `/boot/system/apps`
    // fallback never duplicates binaries already categorized elsewhere (e.g.
    // AirPrint in Preferences or NetworkStatus in Desktop applets).
    let extras = scan_haiku_menu_extras_with_state(
        &applet_dirs,
        &demo_dirs,
        &home.join("config/settings/deskbar/menu"),
        &mut state,
    );
    collect_canonical_targets(&extras, &mut state.excluded_fallback_targets);
    collect_canonical_targets(
        &load_system_preferences(),
        &mut state.excluded_fallback_targets,
    );

    let mut entries = scan_menu_tree_with_state(&menu_dirs, &fallback_dirs, false, 0, &mut state);
    let mut seen: HashSet<String> = entries
        .iter()
        .map(|e| e.name.to_ascii_lowercase())
        .collect();
    for extra in extras {
        if seen.insert(extra.name.to_ascii_lowercase()) {
            entries.push(extra);
        }
    }
    // Keep folders cleanly grouped before individual apps
    entries.sort_by(|a, b| {
        b.is_folder
            .cmp(&a.is_folder)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    entries
}

pub fn load_system_preferences() -> Vec<MenuAppEntry> {
    let home = renku_kit::user_home_dir("/boot/home");
    let menu_dirs = vec![
        PathBuf::from("/boot/system/data/deskbar/menu/Preferences"),
        home.join("config/data/deskbar/menu/Preferences"),
        home.join("config/non-packaged/data/deskbar/menu/Preferences"),
        home.join("config/settings/deskbar/menu/Preferences"),
    ];
    let fallback_dirs = vec![PathBuf::from("/boot/system/preferences")];
    scan_menu_tree(&menu_dirs, &fallback_dirs, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_menu_dirs_sorts_deduplicates_and_ignores_hidden_files() {
        let root = std::env::temp_dir().join(format!("renku_deskbar_menu_{}", std::process::id()));
        let sys_dir = root.join("sys");
        let usr_dir = root.join("usr");
        fs::create_dir_all(&sys_dir).unwrap();
        fs::create_dir_all(&usr_dir).unwrap();

        fs::write(sys_dir.join("Terminal"), b"").unwrap();
        fs::write(sys_dir.join("ActivityMonitor"), b"").unwrap();
        fs::write(sys_dir.join(".hidden"), b"").unwrap();
        // User override with same case-insensitive name wins
        fs::write(usr_dir.join("Terminal"), b"override").unwrap();
        fs::write(usr_dir.join("WebPositive"), b"").unwrap();

        let entries = scan_menu_dirs(&[sys_dir, usr_dir], false);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["ActivityMonitor", "Terminal", "WebPositive"]);
        assert!(entries[1].path.contains("usr"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scan_menu_tree_includes_and_merges_subfolders_while_ignoring_fallback_app_bundles() {
        let root = std::env::temp_dir().join(format!(
            "renku_deskbar_menu_tree_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let sys_menu = root.join("sys_menu");
        let usr_menu = root.join("usr_menu");
        let fallback_apps = root.join("sys_apps");

        fs::create_dir_all(sys_menu.join("Linux")).unwrap();
        fs::create_dir_all(usr_menu.join("Linux/Sub")).unwrap();
        fs::create_dir_all(fallback_apps.join("Pe")).unwrap();

        fs::write(sys_menu.join("Terminal"), b"").unwrap();
        fs::write(sys_menu.join("Linux/Firefox"), b"sys").unwrap();
        fs::write(usr_menu.join("Linux/Firefox"), b"usr").unwrap();
        fs::write(usr_menu.join("Linux/Google Chrome"), b"").unwrap();
        fs::write(usr_menu.join("Linux/Sub/NestedApp"), b"").unwrap();
        fs::write(fallback_apps.join("StyledEdit"), b"").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                fallback_apps.join("StyledEdit"),
                fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
        fs::write(fallback_apps.join("Pe/Pe"), b"").unwrap();

        let entries = scan_menu_tree(&[sys_menu, usr_menu], &[fallback_apps], false);
        let top_names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(top_names, vec!["Linux", "StyledEdit", "Terminal"]);
        assert!(entries[0].is_folder);
        assert!(!entries[1].is_folder);

        let linux_children = resolve_folder_entries(&entries, &["Linux".to_string()])
            .expect("Linux folder resolves");
        let linux_names: Vec<&str> = linux_children.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(linux_names, vec!["Sub", "Firefox", "Google Chrome"]);
        assert!(linux_children[0].is_folder);
        assert!(linux_children[1].path.contains("usr_menu"));

        let nested = resolve_folder_entries(&entries, &["Linux".to_string(), "Sub".to_string()])
            .expect("nested Sub folder resolves");
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].name, "NestedApp");
        assert!(resolve_folder_entries(&entries, &["Missing".to_string()]).is_none());

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn scan_menu_tree_deduplicates_spaced_symlink_against_flat_fallback_binary() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!(
            "renku_deskbar_menu_dedup_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let sys_menu = root.join("menu_apps");
        let fallback_apps = root.join("sys_apps");
        fs::create_dir_all(&sys_menu).unwrap();
        fs::create_dir_all(&fallback_apps).unwrap();

        let bin = fallback_apps.join("ControlCenter");
        fs::write(&bin, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();

        // Deskbar menu symlink uses spaced display name pointing to ControlCenter
        std::os::unix::fs::symlink(&bin, sys_menu.join("Control Center")).unwrap();

        let entries = scan_menu_tree(&[sys_menu], &[fallback_apps], false);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["Control Center"],
            "fallback executable already linked under a spaced menu name must not appear twice"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn menu_slide_eases_forward_left_and_back_right() {
        let pane_w = 304.0;
        let f0 = eval_menu_slide(MenuSlideDirection::ForwardLeft, 0.0, pane_w);
        assert_eq!(f0.outgoing_x, 0.0);
        assert_eq!(f0.incoming_x, pane_w);
        assert!(!f0.finished);

        let f_mid = eval_menu_slide(MenuSlideDirection::ForwardLeft, 0.5, pane_w);
        assert!(f_mid.outgoing_x < -pane_w * 0.5 && f_mid.outgoing_x > -pane_w);
        assert!(f_mid.incoming_x > 0.0 && f_mid.incoming_x < pane_w * 0.5);
        assert!((f_mid.incoming_x - (f_mid.outgoing_x + pane_w)).abs() < 0.1);

        let f1 = eval_menu_slide(MenuSlideDirection::ForwardLeft, 1.0, pane_w);
        assert_eq!(f1.outgoing_x, -pane_w);
        assert_eq!(f1.incoming_x, 0.0);
        assert!(f1.finished);

        let b0 = eval_menu_slide(MenuSlideDirection::BackRight, 0.0, pane_w);
        assert_eq!(b0.outgoing_x, 0.0);
        assert_eq!(b0.incoming_x, -pane_w);

        let b1 = eval_menu_slide(MenuSlideDirection::BackRight, 1.0, pane_w);
        assert_eq!(b1.outgoing_x, pane_w);
        assert_eq!(b1.incoming_x, 0.0);
        assert!(b1.finished);
    }

    #[test]
    fn menu_folder_nav_drills_in_restores_scroll_and_resets() {
        let tree = vec![MenuAppEntry {
            name: "Linux".into(),
            path: "/menu/Linux".into(),
            is_preference: false,
            is_folder: true,
            children: vec![
                MenuAppEntry {
                    name: "Sub".into(),
                    path: "/menu/Linux/Sub".into(),
                    is_preference: false,
                    is_folder: true,
                    children: vec![MenuAppEntry {
                        name: "Nested".into(),
                        path: "/menu/Linux/Sub/Nested".into(),
                        is_preference: false,
                        is_folder: false,
                        children: Vec::new(),
                    }],
                },
                MenuAppEntry {
                    name: "Firefox".into(),
                    path: "/menu/Linux/Firefox".into(),
                    is_preference: false,
                    is_folder: false,
                    children: Vec::new(),
                },
            ],
        }];

        let mut nav = MenuFolderNav::default();
        assert!(nav.is_at_root());
        assert_eq!(nav.resolve(&tree).len(), 1);
        nav.set_scroll_offset(4);

        nav.enter_folder("Linux".into());
        assert_eq!(nav.current_folder(), Some("Linux"));
        assert_eq!(nav.scroll_offset(), 0);
        assert_eq!(nav.resolve(&tree).len(), 2);
        nav.set_scroll_offset(1);

        nav.enter_folder("Sub".into());
        assert_eq!(nav.current_folder(), Some("Sub"));
        assert_eq!(nav.scroll_offset(), 0);
        assert_eq!(nav.resolve(&tree)[0].name, "Nested");

        assert!(nav.go_back());
        assert_eq!(nav.current_folder(), Some("Linux"));
        assert_eq!(nav.scroll_offset(), 1);

        assert!(nav.go_back());
        assert!(nav.is_at_root());
        assert_eq!(nav.scroll_offset(), 4);
        assert!(!nav.go_back());

        nav.enter_folder("Linux".into());
        nav.reset();
        assert!(nav.is_at_root());
        assert_eq!(nav.scroll_offset(), 0);
    }

    #[test]
    fn eval_menu_slide_handles_non_finite_inputs_without_nan_loop() {
        let p1 = eval_menu_slide(MenuSlideDirection::ForwardLeft, f32::NAN, 300.0);
        assert!(p1.finished);
        assert!(p1.outgoing_x.is_finite() && p1.incoming_x.is_finite());
        assert!(p1.outgoing_alpha.is_finite() && p1.incoming_alpha.is_finite());

        let p2 = eval_menu_slide(MenuSlideDirection::BackRight, 0.5, f32::NAN);
        assert!(p2.finished);
        assert!(p2.outgoing_x.is_finite() && p2.incoming_x.is_finite());

        let p3 = eval_menu_slide(MenuSlideDirection::ForwardLeft, f32::INFINITY, 300.0);
        assert!(p3.finished);
    }

    #[test]
    fn scan_menu_tree_bounds_symlink_dag_skips_broken_links_and_resolves_folder_app_collisions() {
        let root = std::env::temp_dir().join(format!(
            "renku_deskbar_menu_sec_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let sys_menu = root.join("sys_menu");
        let usr_menu = root.join("usr_menu");
        let shared_dir = root.join("shared");
        let fallback_dir = root.join("fallback");
        fs::create_dir_all(sys_menu.join("Conflict")).unwrap();
        fs::create_dir_all(&usr_menu).unwrap();
        fs::create_dir_all(&shared_dir).unwrap();
        fs::create_dir_all(&fallback_dir).unwrap();

        // System has folder "Conflict", user overrides with file "Conflict" -> must not duplicate!
        fs::write(sys_menu.join("Conflict/Inner"), b"").unwrap();
        fs::write(usr_menu.join("Conflict"), b"app").unwrap();

        // Non-executable file in flat fallback must be skipped; executable kept
        let non_exec = fallback_dir.join("README.txt");
        fs::write(&non_exec, b"notes").unwrap();
        let exec_app = fallback_dir.join("GoodApp");
        fs::write(&exec_app, b"#!/bin/sh\n").unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&non_exec, fs::Permissions::from_mode(0o644)).unwrap();
            fs::set_permissions(&exec_app, fs::Permissions::from_mode(0o755)).unwrap();
            // Broken symlink must be skipped
            std::os::unix::fs::symlink(root.join("does_not_exist"), usr_menu.join("BrokenLink"))
                .unwrap();
            // Shared directory symlinked into two branches must only be traversed once
            fs::write(shared_dir.join("Leaf"), b"").unwrap();
            std::os::unix::fs::symlink(&shared_dir, usr_menu.join("BranchA")).unwrap();
            std::os::unix::fs::symlink(&shared_dir, usr_menu.join("BranchB")).unwrap();
        }

        let entries = scan_menu_tree(&[sys_menu, usr_menu], &[fallback_dir], false);
        let conflict_count = entries.iter().filter(|e| e.name == "Conflict").count();
        assert_eq!(conflict_count, 1, "folder/app overlay collision must not duplicate entries");
        let conflict = entries.iter().find(|e| e.name == "Conflict").unwrap();
        assert!(!conflict.is_folder, "later user app override must evict earlier folder");

        assert!(entries.iter().all(|e| e.name != "BrokenLink"));
        assert!(entries.iter().all(|e| e.name != "README.txt"));
        assert!(entries.iter().any(|e| e.name == "GoodApp"));

        #[cfg(unix)]
        {
            let a = entries.iter().find(|e| e.name == "BranchA").unwrap();
            let b = entries.iter().find(|e| e.name == "BranchB").unwrap();
            assert_eq!(a.children.len() + b.children.len(), 1, "DAG shared dir must not be scanned twice");
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn filter_menu_entries_ranks_prefix_ahead_of_substring_and_deduplicates() {
        let apps = vec![
            MenuAppEntry {
                name: "Linux".into(),
                path: "/menu/Linux".into(),
                is_preference: false,
                is_folder: true,
                children: vec![MenuAppEntry {
                    name: "Google Chrome".into(),
                    path: "/apps/chrome".into(),
                    is_preference: false,
                    is_folder: false,
                    children: vec![],
                }],
            },
            MenuAppEntry {
                name: "Terminal".into(),
                path: "/boot/system/apps/Terminal".into(),
                is_preference: false,
                is_folder: false,
                children: vec![],
            },
        ];
        let prefs = vec![MenuAppEntry {
            name: "Time".into(),
            path: "/boot/system/preferences/Time".into(),
            is_preference: true,
            is_folder: false,
            children: vec![],
        }];
        let recent = vec![
            RecentItem {
                name: "Terminal".into(),
                path: "/boot/system/apps/Terminal".into(),
                category: RecentCategory::Application,
            },
            RecentItem {
                name: "MyTermNotes.txt".into(),
                path: "/boot/home/MyTermNotes.txt".into(),
                category: RecentCategory::Document,
            },
        ];

        let hits = filter_menu_entries(&apps, &prefs, &recent, "term", 10);
        let names: Vec<&str> = hits.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Terminal", "MyTermNotes.txt"]);

        let chrome = filter_menu_entries(&apps, &prefs, &recent, "chr", 10);
        assert_eq!(chrome.len(), 1);
        assert_eq!(chrome[0].name, "Google Chrome");
    }

    #[test]
    fn scan_haiku_menu_extras_loads_applets_demos_and_custom_user_entries_only() {
        let root = std::env::temp_dir().join(format!(
            "renku_deskbar_menu_extras_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let applets = root.join("applets");
        let demos = root.join("demos");
        let user_root = root.join("user_menu");
        fs::create_dir_all(&applets).unwrap();
        fs::create_dir_all(&demos).unwrap();
        fs::create_dir_all(user_root.join("Applications")).unwrap();
        fs::create_dir_all(user_root.join("Work")).unwrap();
        fs::write(applets.join("ProcessController"), b"").unwrap();
        fs::write(demos.join("GLTeapot"), b"").unwrap();
        fs::write(user_root.join("MyShortcut"), b"").unwrap();
        fs::write(user_root.join("Work/Notes"), b"").unwrap();

        let extras = scan_haiku_menu_extras(&[applets], &[demos], &user_root);
        let names: Vec<&str> = extras.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"Desktop applets"));
        assert!(names.contains(&"Demos"));
        assert!(names.contains(&"Work"));
        assert!(names.contains(&"MyShortcut"));
        assert!(!names.contains(&"Applications"));

        // SEC-M4: leading BiDi chars before '.' or reserved category names must be rejected
        fs::write(user_root.join("\u{202E}.secret"), b"").unwrap();
        fs::write(user_root.join("\u{200E}Applications"), b"").unwrap();
        // SEC-H1: self-referential symlink loop inside user_menu_root must not re-traverse
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&user_root, user_root.join("LoopBack")).unwrap();
        }
        let extras2 = scan_haiku_menu_extras(&[], &[], &user_root);
        let names2: Vec<&str> = extras2.iter().map(|e| e.name.as_str()).collect();
        assert!(!names2.contains(&".secret"));
        assert!(!names2.contains(&"Applications"));
        assert!(!names2.contains(&"LoopBack"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn menu_metrics_preserves_1x_baseline_and_scales_to_native_hidpi_menu_font() {
        let m1 = MenuMetrics::from_font_size(12.0);
        assert_eq!(m1.item_font, 12.0);
        assert_eq!(m1.row_h, 28.0);
        assert_eq!(m1.context_row_h, 30.0);
        assert_eq!(m1.tab_h, 26.0);
        assert_eq!(m1.search_h, 28.0);
        assert_eq!(m1.icon_size, 18.0);
        assert_eq!(m1.renku_menu_size(1920.0, 1080.0), (380.0, 464.0));
        assert_eq!(m1.clock_menu_size(), (264.0, 166.0));
        assert_eq!(m1.app_context_menu_size(4).0, 204.0);
        assert_eq!(m1.overflow_menu_size(5, false).0, 236.0);

        // 2880x1800 Retina Mac (app_server auto ui_scale = 1.5 -> native menu font = 18.0 px)
        let m15 = MenuMetrics::from_font_size(18.0);
        assert_eq!(m15.item_font, 18.0);
        assert!(m15.row_h >= m15.item_font + 16.0);
        assert!(m15.tab_font >= 16.0 && m15.footer_font >= 16.0);
        assert!(m15.badge_font >= 14.0);
        assert!(m15.icon_size >= 24.0 && m15.icon_size <= 32.0);
        let (w15, h15) = m15.renku_menu_size(2880.0, 1800.0);
        assert_eq!((w15, h15), (570.0, 696.0));
        assert!(m15.pane_width(w15) > 500.0);
        assert!(m15.pos_card_width(w15) * 2.0 + 6.0 <= w15 - 20.0);
        assert_eq!(m15.clock_menu_size(), (396.0, 249.0));

        // Scrollable list height and visible row count scale with menu_h (never stuck at 1x 292px)
        let h1 = m1.renku_menu_size(1920.0, 1080.0).1;
        let list_h1 = m1.menu_list_height(h1, false);
        let list_h15 = m15.menu_list_height(h15, false);
        assert!(list_h1 > 320.0 && list_h15 > 500.0);
        let rows1 = m1.visible_menu_rows(h1, false);
        let rows15 = m15.visible_menu_rows(h15, false);
        assert!(rows1 >= 10 && rows15 >= 12);
        assert!(
            (rows15 as f32) * m15.row_h + ((rows15 - 1) as f32) * 2.0 <= list_h15 + 0.5,
            "visible rows must fit cleanly inside list viewport without clipping"
        );
        // Scrollbar thumb spans 0.0 at top and reaches exact 1.0 at max_scroll
        let (top0, th) = MenuMetrics::scrollbar_thumb_fractions(50, rows15, 0, list_h15);
        assert_eq!(top0, 0.0);
        assert!(th > 0.0 && th < 1.0);
        let (top_end, th_end) =
            MenuMetrics::scrollbar_thumb_fractions(50, rows15, 50 - rows15, list_h15);
        assert!((top_end + th_end - 1.0).abs() < 1e-5);
    }

    #[test]
    fn menu_metrics_clamps_extreme_or_non_finite_fonts_and_small_screens() {
        let m_nan = MenuMetrics::from_font_size(f32::NAN);
        assert_eq!(m_nan.item_font, 12.0);

        let m_lo = MenuMetrics::from_font_size(2.0);
        assert_eq!(m_lo.item_font, 10.0);
        assert!(m_lo.row_h >= 24.0);

        let m_hi = MenuMetrics::from_font_size(99.0);
        assert_eq!(m_hi.item_font, 24.0);
        assert!(m_hi.icon_size <= 32.0);

        // Small screen clamping must never overflow viewport
        let (w_small, h_small) = m_hi.renku_menu_size(640.0, 480.0);
        assert!(w_small <= 640.0 - 32.0);
        assert!(h_small <= 480.0 - 80.0);
        assert!(w_small >= 320.0 && h_small >= 320.0);
    }

    #[test]
    fn menu_metrics_popover_controls_preserve_1x_and_scale_proportionally_at_18pt() {
        let m1 = MenuMetrics::from_font_size(12.0);
        assert_eq!(m1.preview_close_button_size(), (16.0, 10.0));
        assert_eq!(m1.preview_page_button_size(), (22.0, 12.0));
        assert_eq!(m1.search_clear_button_size(), (16.0, 10.0));
        assert_eq!(m1.status_dot_size(), 8.0);
        let t1 = m1.toggle_switch_metrics();
        assert_eq!(t1.track_w, 30.0);
        assert_eq!(t1.track_h, 16.0);
        assert_eq!(t1.pad, 2.0);
        assert_eq!(t1.knob, 12.0);
        assert_eq!(t1.active_offset_x, 14.0);

        let m15 = MenuMetrics::from_font_size(18.0);
        assert_eq!(m15.preview_close_button_size(), (24.0, 15.0));
        assert_eq!(m15.preview_page_button_size(), (33.0, 18.0));
        assert_eq!(m15.search_clear_button_size(), (24.0, 15.0));
        assert_eq!(m15.status_dot_size(), 12.0);
        let t15 = m15.toggle_switch_metrics();
        assert_eq!(t15.track_w, 45.0);
        assert_eq!(t15.track_h, 24.0);
        assert_eq!(t15.pad, 3.0);
        assert_eq!(t15.knob, 18.0);
        assert_eq!(t15.active_offset_x, 21.0);
        assert_eq!(t15.pad * 2.0 + t15.knob + t15.active_offset_x, t15.track_w);
        assert!(t15.track_h < m15.context_row_h);
    }
}
