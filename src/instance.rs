// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Safe single-instance exclusive lock under the user's private settings
//! directory (`0700`), using `O_NOFOLLOW`, `0600` permissions, and kernel
//! `File::try_lock()` (no unlink race on exit).

#![forbid(unsafe_code)]

use renku_kit::{create_private_dir_all, user_home_dir};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;

pub fn pid_file_path(preview_mode: bool) -> PathBuf {
    let name = if preview_mode {
        "preview.lock"
    } else {
        "deskbar.lock"
    };
    user_home_dir("/boot/home")
        .join("config/settings/RenkuDeskbar")
        .join(name)
}

pub struct InstanceGuard {
    _file: File,
}

/// Acquires an exclusive non-blocking lock on `path` (refusing symlinks and
/// non-regular files) and records the current PID while the guard is held.
/// The kernel releases the lock automatically when `InstanceGuard` drops,
/// avoiding inode-unlink races between concurrent launches.
pub fn acquire_instance(path: PathBuf) -> Result<InstanceGuard, String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        create_private_dir_all(parent).map_err(|e| format!("create lock dir failed: {e}"))?;
    }

    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = opts
        .open(&path)
        .map_err(|e| format!("open lock file failed: {e}"))?;

    let meta = file
        .metadata()
        .map_err(|e| format!("stat lock file failed: {e}"))?;
    if !meta.is_file() {
        return Err(format!("refusing non-regular lock file {}", path.display()));
    }

    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err(format!(
                "another RenkuDeskbar instance already holds {}",
                path.display()
            ));
        }
        Err(TryLockError::Error(e)) => {
            return Err(format!("lock file failed: {e}"));
        }
    }

    let pid_text = format!("{}\n", std::process::id());
    file.set_len(0)
        .map_err(|e| format!("truncate lock file failed: {e}"))?;
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("seek lock file failed: {e}"))?;
    file.write_all(pid_text.as_bytes())
        .map_err(|e| format!("write PID failed: {e}"))?;
    let _ = file.sync_all();

    Ok(InstanceGuard { _file: file })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn acquires_and_cleans_up_pid_file_and_rejects_symlinks() {
        let dir = std::env::temp_dir().join(format!("renku_deskbar_pid_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let pid_path = dir.join("deskbar.pid");

        {
            let _guard = acquire_instance(pid_path.clone()).unwrap();
            assert!(pid_path.exists());
            // Concurrent lock attempt while held must fail (DB-H5 flock exclusivity)
            assert!(
                acquire_instance(pid_path.clone()).is_err(),
                "second acquire while lock is held must fail"
            );
        }
        // After dropping the first guard, a new instance can acquire cleanly
        let _guard2 = acquire_instance(pid_path.clone()).expect("re-acquire after drop succeeds");
        drop(_guard2);

        #[cfg(unix)]
        {
            let symlink_lock = dir.join("symlink.lock");
            let target = dir.join("victim");
            fs::write(&target, b"keep").unwrap();
            std::os::unix::fs::symlink(&target, &symlink_lock).unwrap();
            assert!(acquire_instance(symlink_lock).is_err());
            assert_eq!(fs::read(&target).unwrap(), b"keep");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pid_file_path_lives_under_private_user_settings_not_world_writable_tmp() {
        let p = pid_file_path(false);
        assert!(
            !p.starts_with("/tmp"),
            "lock path must not live in world-writable /tmp: {}",
            p.display()
        );
    }
}
