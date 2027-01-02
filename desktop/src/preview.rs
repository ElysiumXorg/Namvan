// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! A disposable, unprivileged webview for an already running development site.
use crate::projects::Projects;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use tauri::{
    webview::NewWindowResponse, AppHandle, Manager, State, Url, WebviewUrl, WebviewWindowBuilder,
};

fn local(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(|host| {
            host == "localhost"
                || host
                    .trim_matches(['[', ']'])
                    .parse::<IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        })
}

fn allowed(url: &Url, start: &Url) -> bool {
    local(url) && url.origin() == start.origin()
}

pub fn close(app: &AppHandle, project: usize, task: Option<usize>) -> Result<(), String> {
    let prefix = match task {
        Some(id) => format!("preview-{project}-{id}-"),
        None => format!("preview-{project}-"),
    };
    for (label, window) in app.webview_windows() {
        if label.starts_with(&prefix) {
            window.destroy().map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn web_preview(
    app: AppHandle,
    projects: State<'_, Projects>,
    project_id: usize,
    task_id: usize,
    address: Option<String>,
) -> Result<(), String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let task = projects.task(project_id, task_id)?;
    let Some(address) = address else {
        return close(&app, project_id, Some(task_id));
    };
    task.directory()?;
    let start = Url::parse(address.trim())
        .ok()
        .filter(local)
        .ok_or("Enter a local HTTP or HTTPS address without credentials.")?;
    close(&app, project_id, Some(task_id))?;
    let label = format!(
        "preview-{project_id}-{task_id}-{}",
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let title = format!("Preview · {}", start.origin().ascii_serialization());
    WebviewWindowBuilder::new(&app, label, WebviewUrl::External(start.clone()))
        .title(title)
        .inner_size(920., 680.)
        .incognito(true)
        .on_navigation(move |url| allowed(url, &start))
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .on_download(|_, _| false)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_stays_on_the_requested_loopback_origin() {
        let url = |s| Url::parse(s).unwrap();
        let start = url("http://localhost:5173/");
        assert!(allowed(&url("http://localhost:5173/docs?q=x#here"), &start));
        for s in [
            "http://localhost:5174/",
            "https://localhost:5173/",
            "http://127.0.0.1:5173/",
            "tauri://localhost/",
            "http://user@localhost:5173/",
        ] {
            assert!(!allowed(&url(s), &start));
        }
        for s in ["https://127.0.0.1/", "http://[::1]:8080/"] {
            assert!(local(&url(s)));
        }
        for s in [
            "https://localhost.example.org/",
            "http://localhost@example.org/",
            "http://0.0.0.0/",
            "file:///tmp/path",
            "ipc://localhost/anything",
            "data:text/plain,value",
        ] {
            assert!(!local(&url(s)));
        }
    }
}
