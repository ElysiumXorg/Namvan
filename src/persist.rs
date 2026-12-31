//! Atomic files for saved sessions, layout, and user settings.

use crate::json::{self, Value};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn state_path(home: &Path) -> PathBuf {
    home.join("state.json")
}

pub fn config_path(home: &Path) -> PathBuf {
    home.join("config")
}

/// Write `data` to `path` by replacing it with a fully flushed temporary file.
pub fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(data)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    if let Some(dir) = path.parent() {
        if let Ok(dir) = File::open(dir) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

pub fn load_state(home: &Path) -> Option<Value> {
    let text = fs::read_to_string(state_path(home)).ok()?;
    json::parse(&text).ok()
}

pub fn save_state(home: &Path, value: &Value) -> io::Result<()> {
    let mut text = value.stringify();
    text.push('\n');
    let path = state_path(home);
    // A program may repaint the same screen. Only replace a changed snapshot.
    if fs::read(&path).is_ok_and(|old| old == text.as_bytes()) {
        return Ok(());
    }
    atomic_write(&path, text.as_bytes())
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
                _ => {}
            }
        }
    }

    pub fn save(&self, home: &Path) -> io::Result<()> {
        let text = format!(
            "# namvan user settings\ntheme={}\nicons={}\nconfirm_stop={}\nsidebar={}\nshell={}\nresume={}\n",
            self.theme,
            self.icons,
            if self.confirm_stop { "yes" } else { "no" },
            self.sidebar,
            self.shell,
            self.resume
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
