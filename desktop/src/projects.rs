// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! An open folder owns tasks, each with independent scratch chats.
//! Existing PTYs remain daemon-owned.

use crate::{claude, codex, pi};
use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use tauri::State;

pub struct Project {
    id: usize,
    folder: String,
    tasks: Mutex<Tasks>,
}

pub struct Task {
    folder: String,
    pub pi: pi::Chat,
    pub codex: codex::Chat,
    pub claude: claude::Chat,
}

impl Task {
    pub fn directory(&self) -> Result<&str, String> {
        checked_folder(&self.folder)
    }

    fn shutdown(&self) {
        self.claude.shutdown();
        self.codex.shutdown();
        self.pi.shutdown();
    }
}

#[derive(Default)]
struct Tasks {
    next: usize,
    open: std::collections::HashMap<usize, Arc<Task>>,
}

// A deleted folder or a replacement symlink must not silently redirect a launch.
fn checked_folder(folder: &str) -> Result<&str, String> {
    if directory(Path::new(folder))? != folder {
        return Err("Folder changed. Reopen it before starting work.".into());
    }
    Ok(folder)
}

impl Project {
    fn directory(&self) -> Result<&str, String> {
        checked_folder(&self.folder)
    }

    fn create_task(&self, folder: String) -> usize {
        let mut tasks = self.tasks.lock().unwrap();
        tasks.next += 1;
        let id = tasks.next;
        tasks.open.insert(
            id,
            Arc::new(Task {
                folder,
                pi: pi::Chat::default(),
                codex: codex::Chat::default(),
                claude: claude::Chat::default(),
            }),
        );
        id
    }

    pub fn task(&self, id: usize) -> Result<Arc<Task>, String> {
        self.tasks
            .lock()
            .unwrap()
            .open
            .get(&id)
            .cloned()
            .ok_or_else(|| "Task is no longer open.".into())
    }

    fn remove_task(&self, id: usize) -> Result<(), String> {
        let task = self
            .tasks
            .lock()
            .unwrap()
            .open
            .remove(&id)
            .ok_or("Task is no longer open.")?;
        task.shutdown();
        Ok(())
    }

    fn shutdown(&self) {
        let open = std::mem::take(&mut self.tasks.lock().unwrap().open);
        for task in open.into_values() {
            task.shutdown();
        }
    }
}

pub fn agent(program: &str, folder: &str) -> Command {
    let mut command = Command::new(program);
    command.current_dir(folder).env("PWD", folder);
    // A desktop launched from a Namvan shell is not that shell's agent.
    // Neither Pi's extension nor Codex hooks should update its parent.
    for key in [
        "NAMVAN",
        "NAMVAN_SESSION",
        "NAMVAN_SESSION_ID",
        "NAMVAN_PARENT",
        "NAMVAN_SOCK",
    ] {
        command.env_remove(key);
    }
    command
}

fn directory(path: &Path) -> Result<String, String> {
    if !path.is_absolute() {
        return Err("Enter an absolute folder path.".into());
    }
    let folder = path
        .canonicalize()
        .map_err(|e| format!("Cannot open folder: {e}"))?;
    if !folder.is_dir() {
        return Err("Choose a folder, not a file.".into());
    }
    folder
        .into_os_string()
        .into_string()
        .map_err(|_| "Folder path is not UTF-8.".into())
}

#[derive(Default)]
struct Registry {
    next_id: usize,
    open: Vec<Arc<Project>>,
}

#[derive(Default)]
pub struct Projects(Mutex<Registry>);

impl Projects {
    fn open(&self, path: &Path) -> Result<Arc<Project>, String> {
        let folder = directory(path)?;
        let mut registry = self.0.lock().unwrap();
        if let Some(project) = registry.open.iter().find(|p| p.folder == folder) {
            return Ok(project.clone());
        }
        // Never reuse an ID: a delayed answer must not reach a reopened chat.
        registry.next_id += 1;
        let project = Arc::new(Project {
            id: registry.next_id,
            folder,
            tasks: Mutex::default(),
        });
        project.create_task(project.folder.clone());
        registry.open.push(project.clone());
        Ok(project)
    }

    pub fn get(&self, id: usize) -> Result<Arc<Project>, String> {
        self.0
            .lock()
            .unwrap()
            .open
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .ok_or_else(|| "Project is no longer open.".into())
    }

    pub fn task(&self, project_id: usize, task_id: usize) -> Result<Arc<Task>, String> {
        self.get(project_id)?.task(task_id)
    }

    fn close(&self, id: usize) -> Result<(), String> {
        let project = {
            let mut registry = self.0.lock().unwrap();
            let index = registry
                .open
                .iter()
                .position(|p| p.id == id)
                .ok_or("Project is no longer open.")?;
            registry.open.remove(index)
        };
        project.shutdown();
        Ok(())
    }

    pub fn shutdown(&self) {
        let open = std::mem::take(&mut self.0.lock().unwrap().open);
        for project in open {
            project.shutdown();
        }
    }
}

#[tauri::command]
pub async fn open_project(
    projects: State<'_, Projects>,
    path: Option<String>,
) -> Result<Value, String> {
    let path = match path {
        Some(path) => path.into(),
        None => std::env::current_dir().map_err(|e| e.to_string())?,
    };
    let project = projects.open(&path)?;
    Ok(json!({"id":project.id, "folder":project.folder}))
}

#[tauri::command]
pub async fn create_task(
    projects: State<'_, Projects>,
    project_id: usize,
    branch: Option<String>,
) -> Result<Value, String> {
    let project = projects.get(project_id)?;
    let mut folder = project.directory()?.to_owned();
    if let Some(branch) = branch {
        folder =
            tauri::async_runtime::spawn_blocking(move || crate::git::worktree(&folder, &branch))
                .await
                .map_err(|e| e.to_string())??;
    }
    let id = project.create_task(folder.clone());
    Ok(json!({"id":id, "folder":folder}))
}

#[tauri::command]
pub async fn delete_task(
    app: tauri::AppHandle,
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
) -> Result<(), String> {
    crate::preview::close(&app, project_id, Some(task_id))?;
    projects.get(project_id)?.remove_task(task_id)
}

#[tauri::command]
pub async fn close_project(
    app: tauri::AppHandle,
    projects: State<'_, Projects>,
    project_id: usize,
) -> Result<(), String> {
    crate::preview::close(&app, project_id, None)?;
    projects.close(project_id)
}

#[cfg(target_os = "macos")]
#[tauri::command]
pub fn pick_folder(folder: String) -> Result<Option<String>, String> {
    use objc2_app_kit::{NSModalResponseOK, NSOpenPanel};
    use objc2_foundation::{MainThreadMarker, NSURL};
    let mtm = MainThreadMarker::new().ok_or("The folder picker needs the main thread.")?;
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(false);
    panel.setCanChooseDirectories(true);
    panel.setAllowsMultipleSelection(false);
    if !folder.is_empty() {
        panel.setDirectoryURL(NSURL::from_directory_path(folder).as_deref());
    }
    if panel.runModal() != NSModalResponseOK {
        return Ok(None);
    }
    panel
        .URL()
        .and_then(|url| url.to_file_path())
        .and_then(|p| p.into_os_string().into_string().ok())
        .map(Some)
        .ok_or_else(|| "Could not read the selected folder path.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_share_chat_but_reopened_folders_have_new_ids() {
        let projects = Projects::default();
        let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
        let a = projects.open(folder).unwrap();
        let b = projects.open(&folder.join("src")).unwrap();
        let alias = projects.open(&folder.join("src/..")).unwrap();
        assert!(Arc::ptr_eq(&a, &alias));
        assert_ne!(a.id, b.id);
        assert_ne!(a.directory().unwrap(), b.directory().unwrap());
        projects.close(a.id).unwrap();
        let reopened = projects.open(folder).unwrap();
        assert_ne!(a.id, reopened.id);
        assert!(projects.get(a.id).is_err());
        assert!(Arc::ptr_eq(&projects.get(b.id).unwrap(), &b));
    }

    #[test]
    fn task_ids_are_scoped_and_deleted_chats_are_never_reused() {
        let projects = Projects::default();
        let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
        let a = projects.open(folder).unwrap();
        let b = projects.open(&folder.join("src")).unwrap();
        assert!(!Arc::ptr_eq(&a.task(1).unwrap(), &b.task(1).unwrap()));
        let second = a.create_task(b.folder.clone());
        assert_eq!(a.task(second).unwrap().directory().unwrap(), b.folder);
        assert_eq!(a.task(1).unwrap().directory().unwrap(), a.folder);
        assert!(projects.task(b.id, second).is_err());
        assert!(!Arc::ptr_eq(&a.task(1).unwrap(), &a.task(second).unwrap()));
        a.remove_task(second).unwrap();
        assert_ne!(a.create_task(a.folder.clone()), second);
        assert!(projects.task(a.id, second).is_err());
        projects.close(a.id).unwrap();
        assert!(a.task(1).is_err());
        assert!(b.task(1).is_ok());
    }

    #[test]
    fn rejected_paths_leave_the_open_project_alone() {
        let projects = Projects::default();
        let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
        let existing = projects.open(folder).unwrap();
        for path in [
            folder.join("Cargo.toml"),
            folder.join("missing-folder"),
            "src".into(),
        ] {
            assert!(projects.open(&path).is_err());
        }
        assert!(Arc::ptr_eq(&projects.get(existing.id).unwrap(), &existing));
    }
}
