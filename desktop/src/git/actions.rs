// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Explicit, separate operations. No shell, automatic staging, implicit push
//! or deletion of a worktree when its temporary task goes away.

use super::{changes, git, inspect, output, patch, program};
use crate::projects::Projects;
use serde_json::{json, Value};
use std::path::Path;
use tauri::State;

fn line(folder: &str, args: &[&str]) -> Result<String, String> {
    let mut text = String::from_utf8(output(inspect(folder).args(args), false)?)
        .map_err(|_| "Git returned non-UTF-8 text.")?;
    if text.ends_with('\n') {
        text.pop();
    }
    Ok(text)
}

fn check_branch(folder: &str, name: &str) -> Result<(), String> {
    if name.starts_with('-')
        || name == "HEAD"
        || output(
            inspect(folder).args(["check-ref-format", &format!("refs/heads/{name}")]),
            false,
        )
        .is_err()
    {
        return Err("Enter a valid branch name.".into());
    }
    Ok(())
}

pub fn worktree(folder: &str, branch: &str) -> Result<String, String> {
    check_branch(folder, branch)?;
    let root = line(folder, &["rev-parse", "--show-toplevel"])?;
    let prefix = line(folder, &["rev-parse", "--show-prefix"])?;
    if !prefix.is_empty()
        && line(
            folder,
            &[
                "cat-file",
                "-t",
                &format!("HEAD:{}", prefix.trim_end_matches('/')),
            ],
        )? != "tree"
    {
        return Err("This subfolder is not a directory in HEAD.".into());
    }
    let target = format!("{root}-{}", branch.replace('/', "-"));
    // Git also accepts an existing empty folder. Don't reuse someone else's.
    if Path::new(&target).symlink_metadata().is_ok() {
        return Err(format!("Already exists: {target}"));
    }
    output(
        git(folder).args(["worktree", "add", "-b", branch, "--", &target, "HEAD"]),
        false,
    )?;
    // --show-prefix ends with a slash, and joining an empty prefix also
    // appends one. Store the same canonical spelling Task::directory checks.
    let path = Path::new(&target).join(prefix);
    let canonical = path
        .canonicalize()
        .ok()
        .filter(|p| p == &path && p.is_dir())
        .ok_or_else(|| format!("Created {target}, but the project folder is unavailable there."))?;
    Ok(canonical.to_string_lossy().into_owned())
}

pub(super) fn stage(folder: &str, path: &str, kind: &str, preview: &str) -> Result<(), String> {
    let status = changes(folder)?;
    let files = status["files"].as_array().unwrap();
    if !matches!(kind, "unstaged" | "untracked")
        || !files.iter().any(|f| f["path"] == path && f["kind"] == kind)
        || patch(folder, path, kind)? != preview
    {
        return Err("File changed. Refresh and review it before staging.".into());
    }
    // A literal pathspec still recurses into a directory. Stage tracked
    // deletions first, without adding untracked files that replaced them.
    let mut command = git(folder);
    command.arg("add");
    if kind == "unstaged" {
        command.arg("--update");
    } else if files.iter().any(|f| {
        let other = Path::new(f["path"].as_str().unwrap());
        f["kind"] == "unstaged"
            && f["status"] == "D"
            && (other.starts_with(path) || Path::new(path).starts_with(other))
    }) {
        return Err("Stage the conflicting file deletion first.".into());
    }
    output(command.args(["--", path]), false)?;
    Ok(())
}

// git commit takes the entire index, even in a subdirectory. Include modes
// and full object IDs so a new staged version invalidates the open dialog.
fn staged(folder: &str) -> Result<Vec<Value>, String> {
    let prefix = line(folder, &["rev-parse", "--show-prefix"])?;
    let raw = output(
        inspect(folder).args([
            "diff",
            "--cached",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-renames",
            "--no-relative",
            "--no-ext-diff",
            "--no-textconv",
        ]),
        false,
    )?;
    let raw = std::str::from_utf8(&raw).map_err(|_| "Non-UTF-8 path in index.")?;
    let mut records = raw.split_terminator('\0');
    let mut files = Vec::new();
    while let Some(entry) = records.next() {
        let path = records
            .next()
            .ok_or("Invalid staged file record")?
            .strip_prefix(&prefix)
            .ok_or("Files outside this project are staged. Open the repository root to commit.")?;
        files.push(json!({"path":path, "entry":entry}));
    }
    Ok(files)
}

// Keep credentials in Git, never in the dialog or gh arguments.
fn origin(folder: &str, push: bool) -> Result<String, String> {
    let mut args = vec!["remote", "get-url"];
    if push {
        args.push("--push");
    }
    args.extend(["--all", "origin"]);
    let url = line(folder, &args)?;
    if url.contains('\n') {
        return Err("Multiple origin URLs. Choose the destination in a terminal.".into());
    }
    if let Some((scheme, rest)) = url.split_once("://") {
        let rest = rest.split(['?', '#']).next().unwrap();
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = authority.rsplit('@').next().unwrap();
        return Ok(format!("{scheme}://{host}/{path}"));
    }
    if let Some((host, path)) = url.split_once(':').filter(|(host, _)| !host.contains('/')) {
        return Ok(format!("{}:{path}", host.rsplit('@').next().unwrap()));
    }
    Ok(url)
}

fn github(url: &str) -> Result<&str, String> {
    let repo = ["https://github.com/", "ssh://github.com/", "github.com:"]
        .into_iter()
        .find_map(|prefix| url.strip_prefix(prefix))
        .ok_or("PR creation needs a GitHub origin.")?
        .trim_end_matches('/');
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    if !repo
        .split_once('/')
        .is_some_and(|(owner, name)| !owner.is_empty() && !name.is_empty() && !name.contains('/'))
    {
        return Err("Expected a GitHub owner and repository.".into());
    }
    Ok(repo)
}

pub(super) fn plan(folder: &str, action: &str) -> Result<Value, String> {
    let branch = line(folder, &["branch", "--show-current"])?;
    if branch.is_empty() {
        return Err("HEAD is detached. Check out a branch first.".into());
    }
    match action {
        "commit" => {
            // An unborn branch has no object yet. Don't mask other Git errors.
            let head = line(
                folder,
                &[
                    "for-each-ref",
                    "--format=%(objectname)",
                    &format!("refs/heads/{branch}"),
                ],
            )?;
            let head = (!head.is_empty()).then_some(head);
            Ok(json!({"action":action, "branch":branch, "head":head, "files":staged(folder)?}))
        }
        "push" | "pr" => {
            let head = line(folder, &["rev-parse", "--verify", "HEAD"])?;
            let mut remote = origin(folder, true)?;
            if action == "pr" {
                let repo = github(&remote)?;
                if github(&origin(folder, false)?)? != repo {
                    return Err(
                        "PR creation needs a matching GitHub origin for fetch and push.".into(),
                    );
                }
                remote = format!("github.com/{repo}");
            }
            Ok(json!({"action":action, "branch":branch, "head":head, "remote":remote}))
        }
        _ => Err("Unknown Git action.".into()),
    }
}

pub(super) fn execute(
    folder: &str,
    expected: &Value,
    title: &str,
    body: &str,
    base: &str,
) -> Result<String, String> {
    let action = expected["action"].as_str().ok_or("Missing Git action")?;
    let current = plan(folder, action)?;
    if current != *expected {
        return Err("Git state changed. Reopen the action to review it.".into());
    }
    let branch = current["branch"].as_str().unwrap();
    let head = current["head"].as_str().unwrap_or_default();
    let reference = format!("refs/heads/{branch}");
    if action != "push" && title.trim().is_empty() {
        return Err("Enter a title.".into());
    }
    match action {
        "commit" => {
            if current["files"].as_array().unwrap().is_empty() {
                return Err("Stage files first.".into());
            }
            let mut command = git(folder);
            command.args(["commit", "-m", title]);
            if !body.is_empty() {
                command.args(["-m", body]);
            }
            output(&mut command, false)?;
            Ok(format!("Committed staged files on {branch}."))
        }
        "push" => {
            output(
                git(folder).args(["push", "origin", &format!("{head}:{reference}")]),
                false,
            )?;
            Ok(format!("Pushed {branch} to origin."))
        }
        "pr" => {
            check_branch(folder, base)?;
            let remote = current["remote"].as_str().unwrap();
            if line(folder, &["ls-remote", "--refs", "origin", &reference])?
                != format!("{head}\t{reference}")
            {
                return Err("Push this branch to origin before creating a pull request.".into());
            }
            let result = output(
                program("gh", folder).args([
                    "pr", "create", "--repo", remote, "--head", branch, "--base", base, "--title",
                    title, "--body", body,
                ]),
                false,
            )?;
            Ok(String::from_utf8_lossy(&result).trim().to_owned())
        }
        _ => unreachable!(),
    }
}

#[tauri::command]
pub async fn git_stage(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    path: String,
    kind: String,
    preview: String,
) -> Result<(), String> {
    let task = projects.task(project_id, task_id)?;
    tauri::async_runtime::spawn_blocking(move || stage(task.directory()?, &path, &kind, &preview))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_plan(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    action: String,
) -> Result<Value, String> {
    let task = projects.task(project_id, task_id)?;
    tauri::async_runtime::spawn_blocking(move || plan(task.directory()?, &action))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_execute(
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    expected: Value,
    title: String,
    body: String,
    base: String,
) -> Result<String, String> {
    let task = projects.task(project_id, task_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        execute(task.directory()?, &expected, &title, &body, &base)
    })
    .await
    .map_err(|e| e.to_string())?
}
