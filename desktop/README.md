# Namvan Desktop (macOS prototype)

Namvan Desktop is an optional Tauri 2 client with a Svelte and TypeScript interface. The terminal package does not install it. The desktop crate and its lockfile are separate so building `namvan` at the repository root does not fetch or compile desktop dependencies.

## Build and run

Use a Mac with Xcode command line tools, recent Rust and Node.js with npm. Development was tested on Apple silicon with Rust 1.100.1 and Node.js 26.15.1. From the repository root:

```sh
cd desktop
npm ci
npm run build
taskpolicy -b cargo build --locked
cd ..
./target/debug/namvan-desktop
```

Run Cargo from `desktop/` so its `.cargo/config.toml` shares the repository's `target/`. Rebuild the UI before rebuilding Rust after frontend edits. Use normal priority for the app. No web server or global Tauri CLI is needed.

## Projects and tasks

The launch directory opens as the first project. Click the folder name at the top of the sidebar to switch projects, choose **Browse…** on macOS, or enter an absolute folder path and click **Open**. A project can be any existing directory. Paths that resolve to the same directory reuse the open project.

Every project starts with a **General** task. Use **+** beside **Tasks** to create another. Select the pencil to rename, complete or delete a task. **Reopen** resumes a completed task with its chats intact. Deleting the last task creates a fresh General task. Deleting a task or closing its project clears the corresponding chats and drafts, not files or daemon sessions.

Each task has separate **Pi chat** and **Codex chat** entries. Switching agents, tasks or projects leaves background chats running and preserves drafts, model choices, attachments and questions. The task list and project picker flag work that needs attention. By default, tasks in one project share the same files. You can work in one task while another runs in the background.

For separate files, select **New Git worktree** when creating a task. Enter a new branch, for example `feature/login`. Git checks out HEAD into a sibling of the repository, e.g. `project-feature-login`. It does not copy uncommitted edits. If you opened a subfolder it must also exist in HEAD. Both chats, new terminals and Changes use the task directory. The branch icon in Tasks identifies these checkouts; the pencil shows the path. The worktree and branch remain on disk even when you delete the task or quit. Open the folder as a project to return to it, or manage it with `git worktree`.

On macOS, closing the window hides it. Reopen it from the Dock. Project and task lists, drafts and chats live in memory only. Quitting clears them and ends the chat processes, not daemon-owned terminals.

## Temporary chats

Install the desired agent on `PATH` and sign in with its CLI first. The first message or model lookup starts that agent in the project folder. Enter sends; Shift+Enter inserts a line break. **Stop** requests cancellation, and **New chat** resets only the selected conversation. Agents can use tools and change files according to their configuration. Temporary chats do not prevent provider logging, extension logs or tool side effects.

**Pi chat** uses `pi --mode rpc --no-session`. The app displays streaming text, tool status and Pi extension questions. New chat asks Pi for a fresh session.

**Codex chat** uses `codex app-server` over stdio (tested with Codex CLI 0.180.0). Follow-up messages share an ephemeral thread. The app shows streaming text, tool status, input questions and approval requests from Codex. Command and file decisions apply to one request; permission grants apply to the current turn. Unsupported server requests return an error, not automatic approval. New chat closes the server; the next message starts a new one.

**Question** means Codex asked for a follow-up without blocking the thread. Select an option, type a reply, or do both. **Send** includes the selection and draft in the next message. Click a selected option again to clear it, or use **×** to dismiss the questions without sending or losing your draft. **Waiting** is different: an agent is holding a request open, such as a command approval.

Click the model name in the composer to search the running agent's catalog. Refresh to reload it. Pi applies a selection by RPC; Codex uses it on the next turn. With no selection the agent uses its configured default.

Use the paperclip to select UTF-8 text files or PNG, JPEG, GIF and WebP images. You can also paste an image. Click a file chip to remove it. **Send** includes the file contents in the request to the agent, not just paths. Text files are appended as named JSON data, images as native image inputs. The chat shows file names. Image support and context limits depend on the model.

## Collaboration and usage

Choose **Delegate…** beside a reply. Select a task in the same project and a receiving agent, then edit the instructions. This appends the instructions and that reply to the destination draft, not the whole conversation or files. A different worktree may not contain the same changes. Review the combined draft, selected answers and any existing attachments before pressing **Send**. Nothing runs just because you switched chats.

Below the composer, click **Usage** or the token count for reported usage. Pi totals sum assistant messages; Codex totals come from the thread. Codex can also report account quota windows, percentage used and reset times. These are the last reported values, not a live balance. Missing data is not zero. There is no separate account login or polling.

## Interactive terminals

Terminal sessions belong to the same local Namvan daemon as the CLI and TUI. Use the matching `namvan` version on `PATH` for **Start daemon**, or start it separately. The session list respects `NAMVAN_HOME` and reconnects without starting or stopping the daemon on its own.

Use **+** beside **All terminal sessions** to start a shell, Pi CLI or Codex CLI in the active task's folder. **This task** groups terminals started here while their processes remain live and the monitor stays connected. The list includes all projects. Select a session to inspect or rename it without reading output or changing its size.

Click **Open terminal** to attach. The terminal replays the daemon's buffered output, accepts input and resizes the PTY to fit. Only one `attach` client can own a session. Use **Detach**, `Ctrl-\` or switch views to release it without stopping the process. You can then use `namvan attach NAME` in the same runtime directory. Closing the window alone keeps the attachment. A daemon restart ends running processes. Private sessions remain visible to live clients on your account but are excluded from Namvan snapshots.

The terminal loads [xterm.js](https://xtermjs.org/) and its fit addon only when opened. The frontend build emits dependency notices in `dist/licenses.md`.

## Git changes

Select **Changes** in a chat header, then choose a file to inspect its unified diff. The right panel shows all local changes under the project folder, not just edits made by the agent. **Staged** compares the index to HEAD; **Unstaged** compares the working tree to the index. The same file can appear in both. Untracked files are compared to an empty file. Renames appear as deletion and addition. Conflicts use Git's diff output; binary files show Git's summary.

Use **Refresh** after external edits or expand the panel for more space. An open panel also refreshes when a chat turn finishes in the same folder. Git on `PATH` is required for worktrees and repository actions. Chat also works outside a repository.

### Review a change

1. In **Workspace**, click a line number. Shift-click another to select a range. Enter a comment. **Save** keeps the excerpt, old and new line numbers and comment in this task's **Reviews** list until deletion or quit. Check **My edit** to identify your own lines. This is a manual label, not a Git operation.
2. **Review with Codex** saves the selection and appends only those rows, the file path and your comment to a review request. Check the draft and send. Asking for a review does not restrict the agent's tools.
3. Use **Delegate…** on the reply to pass findings to Pi. **To Pi** on a selection or saved review can add the original excerpt and comment to the same draft. Send when ready.
4. Select **Reviews → Recheck** to compare the original selection with the current diff. Changed or moved lines keep the original quote. A match checks the excerpt, not the rest of the file or whether the issue is fixed.

Use the source menu next to **Changes** to switch between the entire **Workspace**, saved **Reviews**, **My edits** and individual agent turns. Turn views show only patches reported by the agent, not a before/after snapshot. Pi can report individual edits and Codex a combined turn patch. A shell command or file write may have no patch. **New chat** clears that agent's turn views, not task reviews.

### Stage, commit, push and open a PR

- **Stage file** stages the whole selected unstaged or untracked file, not just review lines. Use the CLI for partial staging, unstaging and resolving conflicts.
- **Commit…** lists the entire staged index, including changes by other tasks or people. If anything is staged outside the open project, open the repository root to commit. Review staged diffs first. The app rechecks staged versions before committing but cannot prevent concurrent edits.
- **Push…** sends the displayed commit and its history to the same branch name on `origin`, without force. **PR…** requires a matching GitHub origin, a pushed branch and a signed-in GitHub CLI (`gh`). Set the base branch, title and description. It does not push for you.

These are separate actions using normal Git commands and repository hooks. They do not run project-specific release scripts. For Namvan itself, follow the [sharing workflow](../README.md#checking-changes-before-sharing-them) instead.

## Focused checks

From `desktop/` after building the frontend:

```sh
npm run check
npm test
taskpolicy -b cargo fmt --check
taskpolicy -b cargo clippy --locked --all-targets -- -D warnings
taskpolicy -b cargo test --locked --bin namvan-desktop
```

See the [core development guide](../README.md#development) and [protocol](../ARCHITECTURE.md). Namvan is licensed under [GPL-3.0-only](../LICENSE) with [additional terms](../NOTICE.md).
