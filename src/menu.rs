// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! RenkuOS Deskbar App Menu model: scans native Haiku/RenkuOS Deskbar menu
//! directories (`Applications`, `Preferences`), deduplicates user/system entries,
//! and provides structured navigation sections.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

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
}

/// Scans Deskbar menu directories in priority order (later dirs win on duplicate
/// display names, matching Haiku's system + user overlay convention) and returns
/// alphabetically sorted entries.
pub fn scan_menu_dirs(dirs: &[PathBuf], is_preference: bool) -> Vec<MenuAppEntry> {
    let mut by_key: BTreeMap<String, MenuAppEntry> = BTreeMap::new();
    for dir in dirs {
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
            // Resolve symlinks to canonical executable target if present,
            // otherwise keep the entry path directly.
            let target = fs::canonicalize(&path).unwrap_or(path);
            if target.is_dir() {
                continue;
            }
            let key = name.to_ascii_lowercase();
            by_key.insert(
                key,
                MenuAppEntry {
                    name,
                    path: target.to_string_lossy().into_owned(),
                    is_preference,
                },
            );
        }
    }
    by_key.into_values().collect()
}

pub fn load_system_applications() -> Vec<MenuAppEntry> {
    let mut dirs = vec![
        PathBuf::from("/boot/system/data/deskbar/menu/Applications"),
        PathBuf::from("/boot/system/apps"),
    ];
    if let Ok(home) = std::env::var("HOME") {
        dirs.push(Path::new(&home).join("config/settings/deskbar/menu/Applications"));
        dirs.push(Path::new(&home).join("config/apps"));
    } else {
        dirs.push(PathBuf::from("/boot/home/config/settings/deskbar/menu/Applications"));
    }
    scan_menu_dirs(&dirs, false)
}

pub fn load_system_preferences() -> Vec<MenuAppEntry> {
    let mut dirs = vec![
        PathBuf::from("/boot/system/data/deskbar/menu/Preferences"),
        PathBuf::from("/boot/system/preferences"),
    ];
    if let Ok(home) = std::env::var("HOME") {
        dirs.push(Path::new(&home).join("config/settings/deskbar/menu/Preferences"));
    } else {
        dirs.push(PathBuf::from("/boot/home/config/settings/deskbar/menu/Preferences"));
    }
    scan_menu_dirs(&dirs, true)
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
}
