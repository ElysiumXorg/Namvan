// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Atomic files for saved sessions, layout, and user settings.

use crate::json::{self, Value};
use crate::{layout, paths};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn state_path(home: &Path) -> PathBuf {
    home.join("state.json")
}

pub fn recovery_path(home: &Path) -> PathBuf {
    home.join("recovery.json")
}

pub fn config_path(home: &Path) -> PathBuf {
    home.join("config")
}

/// Repair a reused file through its descriptor, not a possibly redirected path.
pub fn secure_file(file: &File) -> io::Result<()> {
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a private regular file",
        ));
    }
    if meta.mode() & 0o7777 != 0o600 {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

pub fn open_existing(path: &Path) -> io::Result<Option<File>> {
    match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => {
            secure_file(&file)?;
            Ok(Some(file))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn remove_temp(tmp: &Path) -> io::Result<()> {
    match fs::symlink_metadata(tmp) {
        Ok(m) if m.is_file() => fs::remove_file(tmp),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn sync_dir(path: &Path) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// Never truncate or inherit permissions from an abandoned temporary inode.
fn replace_file(
    path: &Path,
    data: &[u8],
    before_publish: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    remove_temp(&tmp)?;
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| {
        file.write_all(data)?;
        file.sync_all()?;
        before_publish()?;
        fs::rename(&tmp, path)
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    sync_dir(path)
}

pub fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    replace_file(path, data, || Ok(()))
}

pub struct SavedState {
    pub data: Value,
    pub recovered: bool,
}

fn read_snapshot(path: &Path) -> io::Result<Value> {
    let mut text = String::new();
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?
        .read_to_string(&mut text)?;
    parse_snapshot(&text)
}

fn parse_snapshot(text: &str) -> io::Result<Value> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid session snapshot");
    let data = json::parse(text).map_err(|_| invalid())?;
    if !matches!(data.get("version"), None | Some(Value::Number(1 | 2))) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unknown session snapshot version",
        ));
    }
    let mut names = HashSet::new();
    for session in data
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?
    {
        let name = session
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?;
        if !paths::valid_name(name) || !names.insert(name) {
            return Err(invalid());
        }
    }
    if let Some(layout) = data.get("layout") {
        if !layout.is_null() && layout::Layout::from_value(layout).is_none() {
            return Err(invalid());
        }
    }
    Ok(data)
}

pub fn load_state(home: &Path) -> io::Result<Option<SavedState>> {
    use io::ErrorKind::{InvalidData, NotFound};
    let primary_error = match read_snapshot(&state_path(home)) {
        Ok(data) => {
            return Ok(Some(SavedState {
                data,
                recovered: false,
            }))
        }
        Err(e) if matches!(e.kind(), NotFound | InvalidData) => e,
        Err(e) => return Err(e),
    };
    match read_snapshot(&recovery_path(home)) {
        Ok(data) => Ok(Some(SavedState {
            data,
            recovered: true,
        })),
        Err(e) if e.kind() == NotFound && primary_error.kind() == NotFound => {
            for path in [state_path(home), recovery_path(home)] {
                if path.with_extension("tmp").try_exists()? {
                    return Err(io::Error::new(
                        InvalidData,
                        "unfinished snapshot; preserve temporary files and run namvan doctor",
                    ));
                }
            }
            Ok(None)
        }
        Err(_) => Err(io::Error::new(
            InvalidData,
            "cannot restore saved sessions; run namvan doctor before starting again",
        )),
    }
}

/// Run only after validating a committed snapshot and binding the daemon.
pub fn cleanup_temps(home: &Path) -> io::Result<()> {
    for path in [state_path(home), recovery_path(home)] {
        remove_temp(&path.with_extension("tmp"))?;
    }
    Ok(())
}

fn snapshot_bytes(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let Some(mut file) = open_existing(path)? else {
        return Ok(None);
    };
    let mut old = Vec::new();
    file.read_to_end(&mut old)?;
    Ok(Some(old))
}

/// The recovery copy contains current metadata, never old commands or screens.
/// Don't duplicate the serialization when screen saving is disabled.
pub fn save_state(home: &Path, mut root: Value, metadata: Option<Vec<Value>>) -> io::Result<()> {
    let primary = state_path(home);
    let recovery = recovery_path(home);
    let mut text = root.stringify();
    text.push('\n');
    let copy = metadata.map(|sessions| {
        root.set("sessions", Value::Array(sessions));
        let mut copy = root.stringify();
        copy.push('\n');
        copy
    });
    let copy = copy.as_deref().unwrap_or(&text);
    let old = snapshot_bytes(&primary)?;
    let backup = snapshot_bytes(&recovery)?;
    let update_copy = backup.as_deref() != Some(copy.as_bytes());
    let stale = update_copy && backup.is_some();
    let invalidate = || {
        fs::remove_file(&recovery)?;
        sync_dir(&recovery)
    };
    let update_primary = old.as_deref() != Some(text.as_bytes());
    // Retire obsolete metadata only once the primary replacement is flushed.
    // When recovering from the only usable file, keep it until publication.
    let retire_first = stale
        && update_primary
        && old
            .as_deref()
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .is_some_and(|s| parse_snapshot(s).is_ok());
    if update_primary {
        replace_file(&primary, text.as_bytes(), || {
            if retire_first {
                invalidate()?;
            }
            Ok(())
        })?;
    }
    if update_copy {
        if stale && !retire_first {
            invalidate()?;
        }
        atomic_write(&recovery, copy.as_bytes()).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("state.json is current, recovery.json failed: {e}"),
            )
        })?;
    }
    Ok(())
}

/// Preserve a distinct revision of an agent file before changing it.
pub fn backup(path: &Path, original: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let prefix = format!("{name}.namvan-bak-");
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let filename = entry.file_name();
        let Some(suffix) = filename.to_str().and_then(|n| n.strip_prefix(&prefix)) else {
            continue;
        };
        if suffix.parse::<u128>().is_ok()
            && entry.file_type()?.is_file()
            && entry.metadata()?.len() == original.len() as u64
            && fs::read(entry.path())? == original
        {
            return Ok(());
        }
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(dir.join(format!("{prefix}{stamp}")))?;
    file.write_all(original)?;
    file.sync_all()
}

#[derive(Clone, Debug)]
pub struct Config {
    pub theme: String,
    pub icons: String,
    pub confirm_stop: bool,
    pub sidebar: u16,
    pub shell: String,
    pub resume: String,
    pub save_screen: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: "night".into(),
            icons: "unicode".into(),
            confirm_stop: true,
            sidebar: 30,
            shell: String::new(),
            resume: "ask".into(),
            save_screen: false,
        }
    }
}

impl Config {
    pub fn load(home: &Path) -> Self {
        let mut cfg = Self::default();
        // ui.conf is the stage 4 file. config is the v0.1 file and wins.
        cfg.apply_file(&home.join("ui.conf"));
        cfg.apply_file(&config_path(home));
        cfg
    }

    fn apply_file(&mut self, path: &Path) {
        let Ok(text) = fs::read_to_string(path) else {
            return;
        };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            match key {
                "theme" if value == "day" || value == "night" => self.theme = value.to_string(),
                "icons" if value == "nerd" || value == "unicode" => self.icons = value.to_string(),
                "confirm_stop" => self.confirm_stop = value != "no",
                "sidebar" => {
                    if let Ok(n) = value.parse::<u16>() {
                        self.sidebar = n.clamp(18, 42);
                    }
                }
                "shell" => self.shell = value.to_string(),
                "resume" if value == "ask" || value == "no" => self.resume = value.to_string(),
                "save_screen" => self.save_screen = value == "yes",
                _ => {}
            }
        }
    }

    pub fn save(&self, home: &Path) -> io::Result<()> {
        let text = format!(
            "# namvan user settings\ntheme={}\nicons={}\nconfirm_stop={}\nsidebar={}\nshell={}\nresume={}\nsave_screen={}\n",
            self.theme,
            self.icons,
            if self.confirm_stop { "yes" } else { "no" },
            self.sidebar,
            self.shell,
            self.resume,
            if self.save_screen { "yes" } else { "no" }
        );
        atomic_write(&config_path(home), text.as_bytes())?;
        // Keep the stage 4 file in step so an older note about ui.conf still matches.
        let legacy = format!(
            "theme={}\nicons={}\nconfirm_stop={}\n",
            self.theme,
            self.icons,
            if self.confirm_stop { "yes" } else { "no" }
        );
        atomic_write(&home.join("ui.conf"), legacy.as_bytes())
    }
}

/// Session ids accepted for resume. Anything else is refused.
pub fn safe_session_id(id: &str) -> bool {
    let len = id.len();
    (1..=128).contains(&len)
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b':' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_replaces_the_file() {
        let dir = std::env::temp_dir().join(format!("namvan-persist-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("state.json");
        atomic_write(&path, b"one\n").unwrap();
        atomic_write(&path, b"two\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "two\n");
        assert!(!dir.join("state.tmp").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn backups_keep_distinct_versions_without_duplicates() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("namvan-backup-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("settings.json");
        backup(&path, b"one").unwrap();
        backup(&path, b"two").unwrap();
        backup(&path, b"one").unwrap();
        let mut saved = Vec::new();
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            assert_eq!(entry.metadata().unwrap().permissions().mode() & 0o077, 0);
            saved.push(fs::read_to_string(entry.path()).unwrap());
        }
        saved.sort();
        assert_eq!(saved, ["one", "two"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_unsafe_resume_ids() {
        assert!(safe_session_id("abc-123"));
        assert!(!safe_session_id("abc; rm -rf /"));
        assert!(!safe_session_id(""));
    }
}
