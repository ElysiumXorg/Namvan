// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

mod claude;
mod codex;
mod daemon;
mod git;
mod models;
mod pi;
mod preview;
mod projects;
mod terminal;

use tauri::Manager;

// Only a number can leave the workspace. Never use chat text as a Dock label.
#[cfg(target_os = "macos")]
#[tauri::command]
fn set_dock_badge(window: tauri::WebviewWindow, count: u32) -> Result<(), String> {
    window
        .set_badge_count((count != 0).then_some(i64::from(count)))
        .map_err(|e| e.to_string())
}

fn build() -> tauri::App {
    let dispatch: fn(tauri::ipc::Invoke<tauri::Wry>) -> bool = tauri::generate_handler![
        projects::open_project,
        projects::close_project,
        projects::create_task,
        projects::delete_task,
        git::git_changes,
        git::git_patch,
        git::editor::edit_read,
        git::editor::edit_save,
        preview::web_preview,
        git::actions::git_stage,
        git::actions::git_plan,
        git::actions::git_execute,
        #[cfg(target_os = "macos")]
        projects::pick_folder,
        #[cfg(target_os = "macos")]
        set_dock_badge,
        daemon::monitor,
        daemon::start_daemon,
        daemon::new_session,
        daemon::run_automation,
        daemon::final_screen,
        daemon::rename_session,
        terminal::attach_terminal,
        terminal::terminal_input,
        terminal::terminal_resize,
        terminal::detach_terminal,
        pi::open_pi,
        pi::pi_models,
        pi::pi_skills,
        pi::pi_set_model,
        pi::reset_chat,
        pi::prompt,
        pi::answer,
        pi::abort,
        codex::open_codex,
        codex::codex_models,
        codex::codex_catalog,
        codex::codex_prompt,
        codex::codex_answer,
        codex::codex_abort,
        codex::reset_codex,
        claude::open_claude,
        claude::claude_models,
        claude::claude_set_model,
        claude::claude_prompt,
        claude::claude_answer,
        claude::claude_abort,
        claude::reset_claude,
    ];
    tauri::Builder::default()
        .manage(projects::Projects::default())
        .manage(terminal::Terminals::default())
        .invoke_handler(move |invoke| {
            // A preview is not a workspace, even if its page navigates.
            if invoke.message.webview_ref().label() != "main" {
                invoke.resolver.reject("Not a workspace window");
                return true;
            }
            dispatch(invoke)
        })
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
            label,
            event: tauri::WindowEvent::CloseRequested { api, .. },
            ..
        } if label == "main" => {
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
