// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Task-relative Git views. Never interpret a filename as a revision,
//! option, pathspec pattern or shell expression.

pub mod actions;
pub mod editor;
pub use actions::worktree;
#[cfg(test)]
mod tests;

use crate::projects::Projects;
use serde_json::{json, Value};
use std::path::{Component, Path};
use std::process::{Command, Stdio};
use tauri::State;

fn program(name: &str, folder: &str) -> Command {
    let mut command = Command::new(name);
    command
        .current_dir(folder)
        .env("PWD", folder)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .stdin(Stdio::null());
    command
}

fn git(folder: &str) -> Command {
    let mut command = program("git", folder);
    command.args(["--no-pager", "--literal-pathspecs"]);
    command
}

fn inspect(folder: &str) -> Command {
    let mut command = git(folder);
    command
        .env("GIT_NO_LAZY_FETCH", "1")
        .arg("--no-optional-locks");
    command
}

fn output(command: &mut Command, no_index: bool) -> Result<Vec<u8>, String> {
    let result = command.output().map_err(|e| {
        format!(
            "Could not run {} on PATH: {e}",
            command.get_program().to_string_lossy()
        )
    })?;
    // git diff --no-index implies --exit-code: 1 means different, not failed.
    if result.status.success()
        || (no_index && result.status.code() == Some(1) && result.stderr.is_empty())
    {
        return Ok(result.stdout);
    }
    let error = String::from_utf8_lossy(&result.stderr);
    if error.contains("not a git repository") {
        Err("This project is not in a Git working tree.".into())
    } else if error.trim().is_empty() {
        Err(format!("Git exited with {}", result.status))
    } else {
        Err(error.trim().into())
    }
}

fn changes(folder: &str) -> Result<Value, String> {
    // Porcelain paths are always relative to the repository root, even for
    // a pathspec scoped to an open subdirectory. Preserve whitespace exactly.
    let prefix = output(inspect(folder).args(["rev-parse", "--show-prefix"]), false)?;
    let prefix = prefix.strip_suffix(b"\n").unwrap_or(&prefix);
    let bytes = output(
        inspect(folder).args([
            "status",
            "--porcelain=v1",
            "--branch",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--",
            ".",
        ]),
        false,
    )?;
    let mut records = bytes.split(|&b| b == 0);
    let branch = records
        .next()
        .and_then(|r| r.strip_prefix(b"## "))
        .ok_or("Invalid Git status header")?;
    let mut files = Vec::new();
    for record in records.filter(|r| !r.is_empty()) {
        let path = record
            .get(3..)
            .and_then(|p| p.strip_prefix(prefix))
            .ok_or("Invalid project-relative Git path")?;
        let path = std::str::from_utf8(path).map_err(|_| "Git returned a non-UTF-8 filename.")?;
        let mut add = |kind: &str, status: u8| {
            files.push(json!({"kind":kind, "path":path, "status":char::from(status)}))
        };
        match &record[..2] {
            b"??" => add("untracked", b'?'),
            b"DD" | b"AU" | b"UD" | b"UA" | b"DU" | b"AA" | b"UU" => add("conflict", b'U'),
            &[index, worktree] => {
                if index != b' ' {
                    add("staged", index);
                }
                if worktree != b' ' {
                    add("unstaged", worktree);
                }
            }
            _ => unreachable!(),
        }
    }
    Ok(json!({"branch":String::from_utf8_lossy(branch), "files":files}))
}

fn patch(folder: &str, path: &str, kind: &str) -> Result<String, String> {
    let relative = Path::new(path);
    if path.is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("Choose a file in this project.".into());
    }
    let mut command = inspect(folder);
    command.args([
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
    ]);
    let untracked = kind == "untracked";
    if untracked {
        // --no-index doesn't check the worktree or ignore rules. Revalidate
        // against Git and only preview a single file or the symlink itself.
        let files = output(
            inspect(folder).args([
                "ls-files",
                "--others",
                "--exclude-standard",
                "-z",
                "--",
                path,
            ]),
            false,
        )?;
        let file = Path::new(folder).join(relative);
        let ty = file
            .symlink_metadata()
            .map_err(|e| e.to_string())?
            .file_type();
        if files.strip_suffix(&[0]) != Some(path.as_bytes()) || !(ty.is_file() || ty.is_symlink()) {
            return Err("Not an untracked file in this project. Refresh Changes.".into());
        }
        // A bare '-' denotes stdin to --no-index, even after '--'.
        command
            .args(["--no-index", "--", "/dev/null"])
            .arg(format!("./{path}"));
    } else {
        match kind {
            "staged" => {
                command.arg("--cached");
            }
            "unstaged" | "conflict" => {}
            _ => return Err("Unknown Git view".into()),
        }
        command.args(["--relative", "--", path]);
    }
    let bytes = output(&mut command, untracked)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[tauri::command]
pub async fn git_changes(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
) -> Result<Value, String> {
    let task = projects.task(project_id, task_id)?;
    tauri::async_runtime::spawn_blocking(move || changes(task.directory()?))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_patch(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    path: String,
    kind: String,
) -> Result<String, String> {
    let task = projects.task(project_id, task_id)?;
    tauri::async_runtime::spawn_blocking(move || patch(task.directory()?, &path, &kind))
        .await
        .map_err(|e| e.to_string())?
}
