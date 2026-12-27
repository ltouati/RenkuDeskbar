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
/// Installed system path of the `RenkuDeskbar` executable.
pub const RENKU_DESKBAR_APP_PATH: &str = "/boot/system/apps/RenkuDeskbar";
/// Installed system path of the `RenkuDeskbar` Preferences preflet.
pub const RENKU_DESKBAR_PREFS_PATH: &str = "/boot/system/preferences/RenkuDeskbar";

const MAX_LAUNCH_FILE_BYTES: usize = 16 * 1024;

const LAUNCH_OVERRIDE_TEMPLATE: &str = "\
# Replace classic /system/Deskbar with RenkuDeskbar at boot.
# Delete this file (or disable in RenkuDeskbar Preferences) and restart to revert.
service x-vnd.Be-TSKB {
\tlaunch /boot/system/apps/RenkuDeskbar
\tlegacy
}
";

pub fn default_launch_override_path() -> PathBuf {
    user_home_dir("/boot/home").join(LAUNCH_OVERRIDE_REL_PATH)
}

pub fn render_launch_override_config() -> &'static str {
    LAUNCH_OVERRIDE_TEMPLATE
}

/// Parses a Haiku `launch_daemon` config snippet and returns `true` when it
/// overrides `service x-vnd.Be-TSKB` to launch `RenkuDeskbar`.
pub fn parse_launch_override_enabled(contents: &str) -> bool {
    let mut in_tskb_service = false;
    let mut waiting_for_brace = false;
    let mut brace_depth: usize = 0;

    for raw_line in contents.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if !in_tskb_service && !waiting_for_brace {
            if tokens.len() >= 2 && tokens[0] == "service" && tokens[1] == "x-vnd.Be-TSKB" {
                if line.contains('{') {
                    in_tskb_service = true;
                    brace_depth = line.matches('{').count().saturating_sub(line.matches('}').count());
                    if brace_depth == 0 {
                        in_tskb_service = false;
                    }
                } else {
                    waiting_for_brace = true;
                }
            }
            continue;
        }
        if waiting_for_brace {
            if line.contains('{') {
                waiting_for_brace = false;
                in_tskb_service = true;
                brace_depth = line.matches('{').count().saturating_sub(line.matches('}').count());
            } else {
                waiting_for_brace = false;
            }
            continue;
        }

        if tokens.len() >= 2 && tokens[0] == "launch" && tokens[1] == RENKU_DESKBAR_APP_PATH {
            return true;
        }

        brace_depth = brace_depth
            .saturating_add(line.matches('{').count())
            .saturating_sub(line.matches('}').count());
        if brace_depth == 0 {
            in_tskb_service = false;
        }
    }
    false
}

fn validate_override_path(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() || !path.is_absolute() {
        return Err("launch override path must be absolute".to_string());
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("launch override path must not contain '..'".to_string());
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

    if let Some(parent) = path.parent()
        && let Ok(parent_md) = fs::symlink_metadata(parent)
        && (parent_md.file_type().is_symlink() || !parent_md.is_dir())
    {
        return Err("launch override parent directory is a symlink or non-directory".to_string());
    }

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

    if let Some(parent) = path.parent() {
        let mut dir_opts = OpenOptions::new();
        dir_opts.read(true);
        #[cfg(unix)]
        dir_opts.custom_flags(libc::O_NOFOLLOW);
        if let Ok(dir_fd) = dir_opts.open(parent) {
            let _ = dir_fd.sync_all();
        }
    }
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
