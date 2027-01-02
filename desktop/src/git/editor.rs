// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Edit the working file, never a staged blob or a path supplied by a patch.
use super::{inspect, output};
use crate::projects::Projects;
use std::ffi::{CStr, CString};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::sync::atomic::{AtomicU64, Ordering};
use tauri::State;

// Walk by directory descriptor: a concurrent checkout must not turn a parent
// directory into a symlink that redirects the subsequent write.
fn open_at(dir: &File, name: &CStr, flags: i32) -> io::Result<File> {
    let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
    // SAFETY: both arguments stay live; the new descriptor is owned by File.
    let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags, 0o600 as libc::c_int) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn location(folder: &str, path: &str) -> Result<(File, CString), String> {
    if path
        .split('/')
        .any(|s| matches!(s, "" | "." | "..") || s.eq_ignore_ascii_case(".git"))
    {
        return Err("Choose a file in this working tree.".into());
    }
    let listed = output(
        inspect(folder).args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            path,
        ]),
        false,
    )?;
    if !listed
        .split(|&b| b == 0)
        .any(|name| name == path.as_bytes())
    {
        return Err("File no longer listed by Git. Refresh Changes.".into());
    }
    let mut dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(folder)
        .map_err(|e| e.to_string())?;
    let mut parts = path.rsplitn(2, '/');
    let name = CString::new(parts.next().unwrap()).map_err(|e| e.to_string())?;
    if let Some(parent) = parts.next() {
        for part in parent.split('/') {
            let part = CString::new(part).map_err(|e| e.to_string())?;
            dir = open_at(&dir, &part, libc::O_RDONLY | libc::O_DIRECTORY)
                .map_err(|e| e.to_string())?;
        }
    }
    Ok((dir, name))
}

fn read(dir: &File, name: &CStr, flags: i32) -> io::Result<(String, std::fs::Metadata)> {
    let mut file = open_at(dir, name, flags)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(io::Error::other(
            "Choose a regular file without other hard links.",
        ));
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    if text.contains('\0') {
        return Err(io::Error::other("Not a UTF-8 text file."));
    }
    Ok((text, metadata))
}

fn replace(dir: &File, name: &CStr, original: &str, text: &str) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let changed = || io::Error::other("File changed on disk. Copy your edits before reopening it.");
    let (current, meta) = read(dir, name, libc::O_RDWR)?;
    if current != original {
        return Err(changed());
    }
    drop(current);
    if text.contains('\0') {
        return Err(io::Error::other("Not a text file."));
    }
    let temp = CString::new(format!(
        ".namvan-edit-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
    .unwrap();
    let mut out = open_at(dir, &temp, libc::O_CREAT | libc::O_EXCL | libc::O_WRONLY)?;
    let result = (|| {
        out.write_all(text.as_bytes())?;
        out.set_permissions(std::fs::Permissions::from_mode(meta.mode() & 0o777))?;
        out.sync_all()?;
        let (latest, check) = read(dir, name, libc::O_RDONLY)?;
        if latest != original || check.ino() != meta.ino() || check.mode() != meta.mode() {
            return Err(changed());
        }
        // SAFETY: both names are single components relative to this live directory.
        if unsafe {
            libc::renameat(
                dir.as_raw_fd(),
                temp.as_ptr(),
                dir.as_raw_fd(),
                name.as_ptr(),
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })();
    if result.is_err() {
        // SAFETY: only remove the temporary entry we created above.
        unsafe {
            libc::unlinkat(dir.as_raw_fd(), temp.as_ptr(), 0);
        }
    }
    result
}

#[tauri::command]
pub async fn edit_read(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    path: String,
) -> Result<String, String> {
    let task = projects.task(project_id, task_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        let (dir, name) = location(task.directory()?, &path)?;
        read(&dir, &name, libc::O_RDONLY)
            .map(|(text, _)| text)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn edit_save(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    path: String,
    original: String,
    text: String,
) -> Result<(), String> {
    let task = projects.task(project_id, task_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        let (dir, name) = location(task.directory()?, &path)?;
        replace(&dir, &name, &original, &text).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn edit_in_subfolder_preserves_mode_index_and_external_work() {
        let repo = super::super::tests::Repo::new();
        let sub = repo.0.join("src");
        fs::create_dir(&sub).unwrap();
        let file = sub.join("-a [é]");
        fs::write(&file, "index").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o750)).unwrap();
        output(
            super::super::git(repo.folder()).args(["add", "--", "src"]),
            false,
        )
        .unwrap();
        let index = fs::read(repo.0.join(".git/index")).unwrap();
        fs::write(&file, "working").unwrap();
        let (dir, name) = location(sub.to_str().unwrap(), "-a [é]").unwrap();
        assert_eq!(read(&dir, &name, libc::O_RDONLY).unwrap().0, "working");
        replace(&dir, &name, "working", "new\r\n").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "new\r\n");
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o750);
        assert!(replace(&dir, &name, "working", "late").is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "new\r\n");
        assert_eq!(fs::read(repo.0.join(".git/index")).unwrap(), index);
    }

    #[test]
    fn refuse_ignored_binary_and_redirected_paths() {
        let repo = super::super::tests::Repo::new();
        let root = &repo.0;
        let outside = root.parent().unwrap().join("outside");
        fs::write(&outside, "original").unwrap();
        fs::write(root.join(".gitignore"), "hidden\n").unwrap();
        fs::write(root.join("hidden"), "secret").unwrap();
        fs::write(root.join("binary"), b"a\0").unwrap();
        symlink(root.parent().unwrap(), root.join("link")).unwrap();
        for path in [
            "../outside",
            "link/outside",
            ".git/config",
            "/etc/hosts",
            "hidden",
            "",
        ] {
            assert!(location(repo.folder(), path).is_err());
        }
        let (dir, name) = location(repo.folder(), "binary").unwrap();
        assert!(read(&dir, &name, libc::O_RDONLY).is_err());
        fs::remove_file(root.join("binary")).unwrap();
        symlink(&outside, root.join("binary")).unwrap();
        assert!(replace(&dir, &name, "original", "bad").is_err());
        fs::remove_file(root.join("binary")).unwrap();
        fs::hard_link(&outside, root.join("binary")).unwrap();
        assert!(replace(&dir, &name, "original", "bad").is_err());
        assert_eq!(fs::read_to_string(outside).unwrap(), "original");
    }
}
