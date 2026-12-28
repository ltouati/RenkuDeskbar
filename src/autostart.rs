// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Safe, `#![forbid(unsafe_code)]` boot-autostart manager for `RenkuDeskbar`.
//!
//! Manages Haiku/RenkuOS's native user `launch_daemon` override at
//! `/boot/home/config/settings/launch/renku-deskbar` so users can opt in to
//! starting `RenkuDeskbar` automatically at boot (replacing classic
//! `/system/Deskbar`) and revert cleanly at any time.

#![forbid(unsafe_code)]

use renku_kit::{atomic_write_private, read_bounded_file_nofollow, user_home_dir};
use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

/// Relative path under `$HOME` for the user `launch_daemon` override file.
pub const LAUNCH_OVERRIDE_REL_PATH: &str = "config/settings/launch/renku-deskbar";
/// Installed system path of the `Deskbar` executable.
pub const RENKU_DESKBAR_APP_PATH: &str = "/boot/system/apps/Deskbar";
const LEGACY_RENKU_DESKBAR_APP_PATH: &str = "/boot/system/apps/RenkuDeskbar";
/// Installed system path of the `RenkuDeskbar` Preferences preflet.
pub const RENKU_DESKBAR_PREFS_PATH: &str = "/boot/system/preferences/RenkuDeskbar";

const MAX_LAUNCH_FILE_BYTES: usize = 16 * 1024;

const LAUNCH_OVERRIDE_TEMPLATE: &str = "\
# Replace classic /system/Deskbar with RenkuOS Deskbar at boot.
# Delete this file (or disable in RenkuDeskbar Preferences) and restart to revert.
service x-vnd.Be-TSKB {
\tlaunch /boot/system/apps/Deskbar
\tlegacy
}
";

pub fn default_launch_override_path() -> PathBuf {
    user_home_dir("/boot/home").join(LAUNCH_OVERRIDE_REL_PATH)
}

pub fn render_launch_override_config() -> &'static str {
    LAUNCH_OVERRIDE_TEMPLATE
}

#[derive(Debug, PartialEq, Eq)]
enum ConfigToken {
    Word(String),
    LBrace,
    RBrace,
    Semicolon,
    Newline,
}

fn tokenize_launch_config(contents: &str) -> Vec<ConfigToken> {
    let mut tokens = Vec::new();
    let mut chars = contents.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '#' => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        tokens.push(ConfigToken::Newline);
                        break;
                    }
                }
            }
            '\n' => tokens.push(ConfigToken::Newline),
            '{' => tokens.push(ConfigToken::LBrace),
            '}' => tokens.push(ConfigToken::RBrace),
            ';' => tokens.push(ConfigToken::Semicolon),
            c if c.is_whitespace() => {}
            '"' => {
                let mut word = String::new();
                while let Some(c) = chars.next() {
                    if c == '\\' {
                        if let Some(esc) = chars.next() {
                            word.push(esc);
                        }
                    } else if c == '"' {
                        break;
                    } else {
                        word.push(c);
                    }
                }
                tokens.push(ConfigToken::Word(word));
            }
            first => {
                let mut word = String::new();
                word.push(first);
                while let Some(&next) = chars.peek() {
                    if next.is_whitespace() || matches!(next, '{' | '}' | ';' | '#' | '"') {
                        break;
                    }
                    word.push(next);
                    chars.next();
                }
                tokens.push(ConfigToken::Word(word));
            }
        }
    }
    tokens
}

/// Parses a Haiku `launch_daemon` config snippet and returns `true` when its
/// effective `service x-vnd.Be-TSKB` `launch` target is `RenkuDeskbar`.
pub fn parse_launch_override_enabled(contents: &str) -> bool {
    let tokens = tokenize_launch_config(contents);
    let mut i = 0;
    let mut last_launch: Option<String> = None;

    while i < tokens.len() {
        if matches!(&tokens[i], ConfigToken::Word(w) if w == "service")
            && matches!(tokens.get(i + 1), Some(ConfigToken::Word(w)) if w == "x-vnd.Be-TSKB")
        {
            i += 2;
            while matches!(tokens.get(i), Some(ConfigToken::Newline)) {
                i += 1;
            }
            if !matches!(tokens.get(i), Some(ConfigToken::LBrace)) {
                continue;
            }
            i += 1;
            let mut depth: usize = 1;
            let mut stmt_start = true;
            while i < tokens.len() && depth > 0 {
                match &tokens[i] {
                    ConfigToken::LBrace => {
                        depth += 1;
                        stmt_start = true;
                        i += 1;
                    }
                    ConfigToken::RBrace => {
                        depth -= 1;
                        stmt_start = true;
                        i += 1;
                    }
                    ConfigToken::Semicolon | ConfigToken::Newline => {
                        stmt_start = true;
                        i += 1;
                    }
                    ConfigToken::Word(w) if depth == 1 && stmt_start && w == "launch" => {
                        if let Some(ConfigToken::Word(target)) = tokens.get(i + 1) {
                            last_launch = Some(target.clone());
                            i += 2;
                        } else {
                            i += 1;
                        }
                        stmt_start = false;
                    }
                    ConfigToken::Word(_) => {
                        stmt_start = false;
                        i += 1;
                    }
                }
            }
            continue;
        }
        i += 1;
    }

    matches!(
        last_launch.as_deref(),
        Some(RENKU_DESKBAR_APP_PATH | LEGACY_RENKU_DESKBAR_APP_PATH)
    )
}

fn validate_override_path(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() || !path.is_absolute() {
        return Err("launch override path must be absolute".to_string());
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("launch override path must not contain '..'".to_string());
    }
    if path.file_name().is_none() {
        return Err("launch override path must specify a filename".to_string());
    }
    Ok(())
}

pub fn is_boot_autostart_enabled(path: &Path) -> bool {
    if validate_override_path(path).is_err() {
        return false;
    }
    read_bounded_file_nofollow(path, MAX_LAUNCH_FILE_BYTES)
        .ok()
        .is_some_and(|raw| parse_launch_override_enabled(&raw))
}

pub fn set_boot_autostart(path: &Path, enabled: bool) -> Result<(), String> {
    validate_override_path(path)?;
    if enabled {
        return atomic_write_private(path, render_launch_override_config().as_bytes());
    }

    let parent = path
        .parent()
        .ok_or_else(|| "launch override path has no parent directory".to_string())?;
    match fs::symlink_metadata(parent) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("inspect launch override directory failed: {e}")),
        Ok(parent_md) => {
            if parent_md.file_type().is_symlink() || !parent_md.is_dir() {
                return Err(
                    "launch override parent directory is a symlink or non-directory".to_string(),
                );
            }
        }
    }

    let mut dir_opts = OpenOptions::new();
    dir_opts.read(true);
    #[cfg(unix)]
    dir_opts.custom_flags(libc::O_NOFOLLOW);
    let dir_fd = dir_opts
        .open(parent)
        .map_err(|e| format!("open launch override directory failed: {e}"))?;

    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("inspect launch override failed: {e}")),
        Ok(md) => {
            if md.file_type().is_symlink() || !md.is_file() {
                return Err("refusing to remove symlink or non-regular file".to_string());
            }
        }
    }

    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("remove launch override failed: {e}")),
    }

    let _ = dir_fd.sync_all();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "renku_deskbar_autostart_{tag}_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn enable_and_disable_roundtrip_writes_valid_launch_override_and_cleans_up() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("launch").join("renku-deskbar");

        assert!(!is_boot_autostart_enabled(&path));
        set_boot_autostart(&path, true).expect("enable boot autostart succeeds");
        assert!(is_boot_autostart_enabled(&path));

        let raw = fs::read_to_string(&path).expect("launch file readable");
        assert!(raw.contains("service x-vnd.Be-TSKB"));
        assert!(raw.contains(RENKU_DESKBAR_APP_PATH));
        assert!(raw.contains("legacy"));

        // Re-enabling is idempotent
        set_boot_autostart(&path, true).expect("re-enable succeeds");
        assert!(is_boot_autostart_enabled(&path));

        // Disabling removes the override file cleanly
        set_boot_autostart(&path, false).expect("disable boot autostart succeeds");
        assert!(!path.exists());
        assert!(!is_boot_autostart_enabled(&path));

        // Disabling when already absent is idempotent
        set_boot_autostart(&path, false).expect("repeat disable is idempotent");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parser_ignores_comments_and_requires_service_and_launch_target() {
        assert!(parse_launch_override_enabled(render_launch_override_config()));
        assert!(!parse_launch_override_enabled(
            "# service x-vnd.Be-TSKB {\n# launch /boot/system/apps/RenkuDeskbar\n# }\n"
        ));
        assert!(!parse_launch_override_enabled(
            "service x-vnd.Be-TSKB {\n\tlaunch /system/Deskbar\n}\n"
        ));
        assert!(!parse_launch_override_enabled(
            "service x-vnd.Other-App {\n\tlaunch /boot/system/apps/RenkuDeskbar\n}\n"
        ));
    }

    #[test]
    fn parser_handles_single_line_quotes_semicolons_braces_and_last_launch_wins() {
        // Single-line block with semicolon
        assert!(parse_launch_override_enabled(
            "service x-vnd.Be-TSKB { launch /boot/system/apps/RenkuDeskbar; legacy }"
        ));
        // Attached brace and quoted path
        assert!(parse_launch_override_enabled(
            "service x-vnd.Be-TSKB{\n\tlaunch \"/boot/system/apps/RenkuDeskbar\"\n}"
        ));
        // Last launch directive wins (reverted back to classic Deskbar)
        assert!(!parse_launch_override_enabled(
            "service x-vnd.Be-TSKB {\n\tlaunch /boot/system/apps/RenkuDeskbar\n\tlaunch /system/Deskbar\n}"
        ));
        assert!(parse_launch_override_enabled(
            "service x-vnd.Be-TSKB {\n\tlaunch /system/Deskbar\n\tlaunch /boot/system/apps/RenkuDeskbar\n}"
        ));
        // Closing brace before launch must not match outside block
        assert!(!parse_launch_override_enabled(
            "service x-vnd.Be-TSKB {\n\tlegacy\n} launch /boot/system/apps/RenkuDeskbar"
        ));
        // Root path / missing filename must be rejected on both enable and disable
        assert!(set_boot_autostart(Path::new("/"), true).is_err());
        assert!(set_boot_autostart(Path::new("/"), false).is_err());
    }

    #[test]
    fn rejects_parent_traversal_and_symlink_targets_on_enable_and_disable() {
        let dir = temp_dir("security");
        fs::create_dir_all(&dir).unwrap();

        assert!(set_boot_autostart(Path::new("/tmp/../etc/renku-deskbar"), true).is_err());
        assert!(set_boot_autostart(Path::new("/tmp/../etc/renku-deskbar"), false).is_err());

        #[cfg(unix)]
        {
            let real_target = dir.join("victim");
            fs::write(&real_target, "keep me").unwrap();
            let link = dir.join("renku-deskbar");
            std::os::unix::fs::symlink(&real_target, &link).unwrap();

            assert!(!is_boot_autostart_enabled(&link));
            assert!(set_boot_autostart(&link, true).is_err());
            assert!(set_boot_autostart(&link, false).is_err());
            assert_eq!(fs::read_to_string(&real_target).unwrap(), "keep me");
            assert!(fs::symlink_metadata(&link).is_ok());

            let linked_dir = dir.join("linked_launch");
            let real_subdir = dir.join("real_subdir");
            fs::create_dir_all(&real_subdir).unwrap();
            std::os::unix::fs::symlink(&real_subdir, &linked_dir).unwrap();
            assert!(set_boot_autostart(&linked_dir.join("renku-deskbar"), true).is_err());
            assert!(set_boot_autostart(&linked_dir.join("renku-deskbar"), false).is_err());
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
