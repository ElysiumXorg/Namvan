// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

mod codex;
mod daemon;
mod git;
mod models;
mod pi;
mod projects;
mod terminal;

use tauri::Manager;

fn build() -> tauri::App {
    tauri::Builder::default()
        .manage(projects::Projects::default())
        .manage(terminal::Terminals::default())
        .invoke_handler(tauri::generate_handler![
            projects::open_project,
            projects::close_project,
            projects::create_task,
            projects::delete_task,
            git::git_changes,
            git::git_patch,
            git::actions::git_stage,
            git::actions::git_plan,
            git::actions::git_execute,
            #[cfg(target_os = "macos")]
            projects::pick_folder,
            daemon::monitor,
            daemon::start_daemon,
            daemon::new_session,
            daemon::rename_session,
            terminal::attach_terminal,
            terminal::terminal_input,
            terminal::terminal_resize,
            terminal::detach_terminal,
            pi::open_pi,
            pi::pi_models,
            pi::pi_set_model,
            pi::reset_chat,
            pi::prompt,
            pi::answer,
            pi::abort,
            codex::open_codex,
            codex::codex_models,
            codex::codex_prompt,
            codex::codex_answer,
            codex::codex_abort,
            codex::reset_codex,
        ])
        .build(tauri::generate_context!())
        .expect("could not launch Namvan")
}

fn on_event(app: &tauri::AppHandle, event: tauri::RunEvent) {
    // Closing a window is not quitting the application on macOS. Keep the
    // webview, including any pending agent question, for Dock reopen.
    match event {
        tauri::RunEvent::Exit => app.state::<projects::Projects>().shutdown(),
        #[cfg(target_os = "macos")]
        tauri::RunEvent::WindowEvent {
            event: tauri::WindowEvent::CloseRequested { api, .. },
            ..
        } => {
            if let Some(window) = app.get_webview_window("main") {
                if window.hide().is_ok() {
                    api.prevent_close();
                }
            }
        }
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen { .. } => {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.set_focus();
            }
        }
        _ => {}
    }
}

fn main() {
    build().run(on_event);
}
