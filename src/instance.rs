// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Safe single-instance PID lock with `0600` permissions and `O_NOFOLLOW`
//! symlink protection so multiple `RenkuDeskbar` launches cleanly replace or
//! yield without racing.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

pub fn pid_file_path(preview_mode: bool) -> PathBuf {
    let name = if preview_mode {
        "renku_deskbar_preview.pid"
    } else {
        "renku_deskbar.pid"
    };
    PathBuf::from("/tmp").join(name)
}

pub struct InstanceGuard {
    path: PathBuf,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Acquires `path` atomically (refusing symlink targets) and returns a RAII
/// cleanup guard.
pub fn acquire_instance(path: PathBuf) -> Result<InstanceGuard, String> {
    if let Ok(meta) = fs::symlink_metadata(&path)
        && meta.file_type().is_symlink()
    {
        return Err(format!("refusing to write symlink PID file {}", path.display()));
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let pid_text = format!("{}\n", std::process::id());
    write_private_file(&tmp, pid_text.as_bytes())?;
    fs::rename(&tmp, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename PID file failed: {e}")
    })?;
    Ok(InstanceGuard { path })
}

fn write_private_file(path: &Path, data: &[u8]) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .map_err(|e| format!("open failed: {e}"))?;
        f.write_all(data).map_err(|e| format!("write failed: {e}"))?;
    }
    #[cfg(not(unix))]
    {
        fs::write(path, data).map_err(|e| format!("write failed: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acquires_and_cleans_up_pid_file_and_rejects_symlinks() {
        let dir = std::env::temp_dir().join(format!("renku_deskbar_pid_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let pid_path = dir.join("deskbar.pid");

        {
            let _guard = acquire_instance(pid_path.clone()).unwrap();
            assert!(pid_path.exists());
        }
        assert!(!pid_path.exists());

        #[cfg(unix)]
        {
            let target = dir.join("victim");
            fs::write(&target, b"keep").unwrap();
            std::os::unix::fs::symlink(&target, &pid_path).unwrap();
            assert!(acquire_instance(pid_path.clone()).is_err());
            assert_eq!(fs::read(&target).unwrap(), b"keep");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
