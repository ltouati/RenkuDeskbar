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

/// Duration of the horizontal folder drill-down slide transition (seconds).
pub const MENU_SLIDE_DURATION_SECS: f32 = 0.18;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuSection {
    Applications,
    Preferences,
    Position,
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

fn scan_level(
    menu_dirs: &[PathBuf],
    flat_fallback_dirs: &[PathBuf],
    is_preference: bool,
    depth: usize,
    visited: &mut HashSet<PathBuf>,
) -> Vec<MenuAppEntry> {
    let mut folders: BTreeMap<String, (String, PathBuf, Vec<PathBuf>)> = BTreeMap::new();
    let mut apps: BTreeMap<String, MenuAppEntry> = BTreeMap::new();

    for dir in menu_dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_string) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let target = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            let key = name.to_ascii_lowercase();
            if target.is_dir() {
                if depth < MAX_MENU_DEPTH {
                    let slot = folders
                        .entry(key)
                        .or_insert_with(|| (name.clone(), path.clone(), Vec::new()));
                    slot.0 = name;
                    slot.1 = path;
                    if !slot.2.contains(&target) {
                        slot.2.push(target);
                    }
                }
            } else {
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
    // executables so internal app bundle folders like `Pe/` are never exposed as menu folders.
    for dir in flat_fallback_dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_string) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let target = fs::canonicalize(&path).unwrap_or(path);
            if target.is_dir() {
                continue;
            }
            let key = name.to_ascii_lowercase();
            if !folders.contains_key(&key) {
                apps.entry(key).or_insert_with(|| MenuAppEntry {
                    name,
                    path: target.to_string_lossy().into_owned(),
                    is_preference,
                    is_folder: false,
                    children: Vec::new(),
                });
            }
        }
    }

    let mut result = Vec::with_capacity(folders.len() + apps.len());
    // Folders first (alphabetically), then applications (alphabetically), so
    // folders like `Linux` are immediately discoverable at the top of the menu.
    for (_key, (name, display_path, sub_dirs)) in folders {
        let mut child_dirs = Vec::new();
        for sd in sub_dirs {
            if visited.insert(sd.clone()) {
                child_dirs.push(sd);
            }
        }
        let children = if child_dirs.is_empty() {
            Vec::new()
        } else {
            let ch = scan_level(&child_dirs, &[], is_preference, depth + 1, visited);
            for sd in &child_dirs {
                visited.remove(sd);
            }
            ch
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
/// executable directories.
pub fn scan_menu_tree(
    menu_dirs: &[PathBuf],
    flat_fallback_dirs: &[PathBuf],
    is_preference: bool,
) -> Vec<MenuAppEntry> {
    let mut visited = HashSet::new();
    for d in menu_dirs {
        if let Ok(canon) = fs::canonicalize(d) {
            visited.insert(canon);
        }
    }
    scan_level(menu_dirs, flat_fallback_dirs, is_preference, 0, &mut visited)
}

/// Scans Deskbar menu directories in priority order (later dirs win on duplicate
/// display names, matching Haiku's system + user overlay convention) and returns
/// alphabetically sorted entries (folders first, then apps).
pub fn scan_menu_dirs(dirs: &[PathBuf], is_preference: bool) -> Vec<MenuAppEntry> {
    scan_menu_tree(dirs, &[], is_preference)
}

pub fn load_system_applications() -> Vec<MenuAppEntry> {
    let home = std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/boot/home"));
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
    scan_menu_tree(&menu_dirs, &fallback_dirs, false)
}

pub fn load_system_preferences() -> Vec<MenuAppEntry> {
    let home = std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/boot/home"));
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
}
