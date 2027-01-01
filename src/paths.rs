// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Runtime directory, socket, and pid-file locations.

use std::env;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub fn home_dir(override_home: Option<&Path>) -> io::Result<PathBuf> {
    if let Some(p) = override_home {
        return Ok(p.to_path_buf());
    }
    if let Ok(p) = env::var("NAMVAN_HOME") {
        if !p.is_empty() {
            return Ok(PathBuf::from(p));
        }
    }
    let home =
        env::var("HOME").map_err(|_| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
    Ok(PathBuf::from(home).join(".namvan"))
}

pub fn ensure_home(home: &Path) -> io::Result<()> {
    fs::create_dir_all(home)?;
    fs::set_permissions(home, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

pub fn socket_path(home: &Path) -> PathBuf {
    home.join("namvan.sock")
}

pub fn pid_path(home: &Path) -> PathBuf {
    home.join("namvan.pid")
}

pub fn lock_path(home: &Path) -> PathBuf {
    home.join("start.lock")
}

pub fn log_path(home: &Path) -> PathBuf {
    home.join("namvan.log")
}

pub fn valid_name(name: &str) -> bool {
    let len = name.len();
    if len == 0 || len > crate::limits::MAX_NAME_LEN {
        return false;
    }
    name.bytes()
        .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'_' || c == b'-')
}
