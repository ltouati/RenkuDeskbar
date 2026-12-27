// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Safe single-instance exclusive lock under the user's private settings
//! directory (`0700`), using `O_NOFOLLOW`, `0600` permissions, and kernel
//! `File::try_lock()` (no unlink race on exit).

#![forbid(unsafe_code)]

use renku_kit::{create_private_dir_all, user_home_dir};
use std::fmt;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Typed error returned by [`acquire_instance`] so callers can cleanly exit on
/// a live peer instance (`AlreadyRunning`) while failing closed on security or
/// filesystem errors (`InvalidPath` / `Io`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcquireError {
    AlreadyRunning(PathBuf),
    InvalidPath(String),
    Io(String),
}

impl fmt::Display for AcquireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyRunning(p) => {
                write!(f, "another RenkuDeskbar instance already holds {}", p.display())
            }
            Self::InvalidPath(msg) | Self::Io(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for AcquireError {}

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
    file: File,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        // Explicitly unlock before closing so any concurrent fork()->execve()
        // child FD inheritance cannot retain the flock past guard teardown (DB-L8).
        let _ = self.file.unlock();
    }
}

fn open_validated_lock_file(path: &Path) -> Result<File, AcquireError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        create_private_dir_all(parent)
            .map_err(|e| AcquireError::Io(format!("create lock dir failed: {e}")))?;
    }

    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts.open(path).map_err(|e| {
        #[cfg(unix)]
        if e.raw_os_error() == Some(libc::ELOOP) {
            return AcquireError::InvalidPath(format!(
                "refusing symlink lock file {}",
                path.display()
            ));
        }
        AcquireError::Io(format!("open lock file failed: {e}"))
    })?;

    let meta = file
        .metadata()
        .map_err(|e| AcquireError::Io(format!("stat lock file failed: {e}")))?;
    if !meta.is_file() {
        return Err(AcquireError::InvalidPath(format!(
            "refusing non-regular lock file {}",
            path.display()
        )));
    }
    Ok(file)
}

/// Validates that `path` and its parent directory are safe (`0700` dir,
/// non-symlink regular file) without taking the flock. Call before stopping a
/// live Deskbar in `--replace` mode so invalid lock paths fail safely (DB-M2).
pub fn validate_lock_path(path: &Path) -> Result<(), AcquireError> {
    let _file = open_validated_lock_file(path)?;
    Ok(())
}

/// Acquires an exclusive non-blocking lock on `path` (refusing symlinks and
/// non-regular files) and records the current PID while the guard is held.
/// The lock is explicitly unlocked on `Drop`, avoiding inode-unlink races and
/// fork FD-inheritance leaks.
pub fn acquire_instance(path: PathBuf) -> Result<InstanceGuard, AcquireError> {
    let mut file = open_validated_lock_file(&path)?;

    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err(AcquireError::AlreadyRunning(path));
        }
        Err(TryLockError::Error(e)) => {
            return Err(AcquireError::Io(format!("lock file failed: {e}")));
        }
    }

    let pid_text = format!("{}\n", std::process::id());
    file.set_len(0)
        .map_err(|e| AcquireError::Io(format!("truncate lock file failed: {e}")))?;
    file.seek(SeekFrom::Start(0))
        .map_err(|e| AcquireError::Io(format!("seek lock file failed: {e}")))?;
    file.write_all(pid_text.as_bytes())
        .map_err(|e| AcquireError::Io(format!("write PID failed: {e}")))?;
    let _ = file.sync_all();

    Ok(InstanceGuard { file })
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
            // Concurrent lock attempt while held must fail with AlreadyRunning
            assert!(
                matches!(
                    acquire_instance(pid_path.clone()),
                    Err(AcquireError::AlreadyRunning(_))
                ),
                "second acquire while lock is held must fail with AlreadyRunning"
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
            assert!(matches!(
                validate_lock_path(&symlink_lock),
                Err(AcquireError::InvalidPath(_))
            ));
            assert!(matches!(
                acquire_instance(symlink_lock),
                Err(AcquireError::InvalidPath(_))
            ));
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
