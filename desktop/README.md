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

Each task has separate **Pi chat**, **Codex chat** and **Claude chat** entries. Switching agents, tasks or projects leaves background chats running and preserves drafts, model choices, attachments and questions. The task list and project picker flag work that needs attention. By default, tasks in one project share the same files. You can work in one task while another runs in the background.

For separate files, select **New Git worktree** when creating a task. Enter a new branch, for example `feature/login`. Git checks out HEAD into a sibling of the repository, e.g. `project-feature-login`. It does not copy uncommitted edits. If you opened a subfolder it must also exist in HEAD. All three chats, new terminals, automations and Changes use the task directory. The branch icon in Tasks identifies these checkouts; the pencil shows the path. The worktree and branch remain on disk even when you delete the task or quit. Open the folder as a project to return to it, or manage it with `git worktree`.

On macOS, closing the window hides it. Reopen it from the Dock. Project and task lists, drafts and chats live in memory only. Quitting clears them and ends the chat processes, not daemon-owned terminals.

## Temporary chats

Install the desired agent on `PATH` and sign in with its CLI first. The first message, model lookup or catalog request starts that agent in the task folder. Use trusted projects: agent startup can load project configuration, extensions and hooks. Enter sends; Shift+Enter inserts a line break. **Stop** requests cancellation, and **New chat** resets only the selected conversation. Agents can use tools and change files according to their configuration. Temporary chats do not prevent provider logging, extension logs or tool side effects.

**Pi chat** uses `pi --mode rpc --no-session`. The app displays streaming text, tool status and Pi extension questions. New chat asks Pi for a fresh session.

**Codex chat** uses `codex app-server` over stdio (tested with Codex CLI 0.180.0). Follow-up messages share an ephemeral thread. The app shows streaming text, tool status, input questions and approval requests from Codex. Command and file decisions apply to one request; permission grants apply to the current turn. Unsupported server requests return an error, not automatic approval. New chat closes the server; the next message starts a new one.

**Claude chat** uses Claude Code's streaming JSON mode with `--no-session-persistence` and host permission prompts (tested with 2.1.358). It keeps a process for follow-ups, shows text and tool status, and routes tool permission requests to the chat. **Allow once** returns the original input for that request only. The footer shows the reported permission mode. Print mode skips the CLI's workspace trust dialog. Configured permissions and hooks still apply, so an action can run without a prompt, for example in `auto` mode. New chat ends the process and clears its model choice. This does not install or change any CLI hooks.

**Question** means Codex asked for a follow-up without blocking the thread. Select an option, type a reply, or do both. **Send** includes the selection and draft in the next message. Click a selected option again to clear it, or use **×** to dismiss the questions without sending or losing your draft. **Waiting** is different: an agent is holding a request open, such as a command approval.

Click the model name in the composer to search the running agent's catalog. Pi and Codex support refresh; Claude reports its list on startup. Pi and Claude apply a selection by protocol; Codex uses it on the next turn. With no selection the agent uses its configured default.

Use the paperclip to select UTF-8 text files or PNG, JPEG, GIF and WebP images. You can also paste an image. Click a file chip to remove it. **Send** includes the file contents in the request to the agent, not just paths. Text files are appended as named JSON data, images as native image inputs. The chat shows file names. Image support and context limits depend on the model.

### Skills and MCP tools

Use the books icon beside the paperclip in Pi or Codex. Search the skills reported by that chat's agent. Selecting a Pi skill prefixes the draft with `/skill:name`. A Codex skill appears as a removable chip. Add instructions and send to include the native skill input. Only enabled skills from the task's catalog are available; the path stays in the Rust client. Refresh the catalog after changes.

In Codex, **MCP tools** requests the configured servers' tool names. Discovery may connect to those servers. Choosing a tool adds its server and name to your draft. Describe the intended action and review before **Send**. Codex decides whether to call the tool under its own permissions. Namvan does not install servers, collect their credentials or call tools directly.

## Task tools

Click **Tools** beside Namvan in the sidebar. Check the task name and directory, especially when working in parallel.

- **Web preview** opens a running `http://` or `https://` site on localhost or a loopback IP in a separate private window. It does not start a server. Navigation stays on the selected origin. Pop-ups and downloads are disabled, and workspace commands are available only to the main window. Pages may still load external resources. Opening another preview for the same task replaces it. Close the preview window, delete the task or close the project to dispose of it. Hiding the workspace alone does not stop a site.
- **Automation** runs a shell command you enter, for example `npm test`. Choose **Manually** or a specific agent, then **Save automation**. **Run now** launches the saved command. An automatic trigger runs after each successful turn of that agent in this task, even in the background, not after a stop, failed turn or unanswered question. A successful turn is not proof the code works. To disable the trigger, save **Manually**. The setting is kept in memory until task deletion, project close or quit.
- Each run starts a private `/bin/sh -c` session with the local daemon. Start the daemon first. No agent output is substituted into the command. Commands can modify files, run project code, overlap with other processes and appear in process listings. Do not put credentials in them. Open the latest session from Tools or use the terminal list. **View final screen** reads the last screen of an exited terminal on demand, not its full history. A running command outlives its task and the desktop window like other daemon sessions.

## Chat notifications

Click the bell in the header to see chats across open projects and tasks. **Waiting** requests come first, then **Question** follow-ups and unseen background results. **Turn ended** means the agent stopped working on that turn, not that the task succeeded. A failed turn or a lost connection during a turn can show **Error**. Stopping a turn does not produce a completion alert.

Select a row to open that chat. Visiting clears an unseen result but never answers or dismisses a question. Each chat has at most one row, not a history of alerts. As with other view switches, leaving an attached terminal detaches it without stopping the process.

On macOS, **Show count in the Dock until quit** is off by default. It shows only the number of chats, even when the window is hidden. No notification text goes to macOS Notification Center. Terminal activity stays in the sidebar and never contributes to the count.

## Collaboration and usage

Choose **Delegate…** beside a reply. Select a task in the same project and a receiving agent, then edit the instructions. This appends the instructions and that reply to the destination draft, not the whole conversation or files. A different worktree may not contain the same changes. Review the combined draft, selected answers and any existing attachments before pressing **Send**. Nothing runs just because you switched chats.

Below the composer, click **Usage** or the token count for reported usage. Pi totals sum assistant messages, Codex totals come from the thread, and Claude totals sum reported turn usage including cache reads and writes. Codex can also report account quota windows, percentage used and reset times. These are the last reported values, not a live balance. Missing data is not zero. There is no separate account login or polling.

## Interactive terminals

Terminal sessions belong to the same local Namvan daemon as the CLI and TUI. Use the matching `namvan` version on `PATH` for **Start daemon**, or start it separately. The session list respects `NAMVAN_HOME` and reconnects without starting or stopping the daemon on its own.

Use **+** beside **All terminal sessions** to start a shell, Pi CLI, Codex CLI, Claude Code, Kiro CLI (`kiro-cli`) or Antigravity CLI (`agy`) in the active task's folder. These are ordinary interactive terminals, not temporary protocol chats. The programs must be on the daemon's `PATH` and may save their own history. **This task** groups terminals started here while their processes remain live and the monitor stays connected. The list includes all projects. Select a session to inspect or rename it without reading output or changing its size.

Click **Open terminal** to attach. The terminal replays the daemon's buffered output, accepts input and resizes the PTY to fit. Only one `attach` client can own a session. Use **Detach**, `Ctrl-\` or switch views to release it without stopping the process. You can then use `namvan attach NAME` in the same runtime directory. Closing the window alone keeps the attachment. A daemon restart ends running processes. Private sessions remain visible to live clients on your account but are excluded from Namvan snapshots.

The terminal loads [xterm.js](https://xtermjs.org/) and its fit addon only when opened. The frontend build emits dependency notices in `dist/licenses.md`.

## Git changes

Select **Changes** in a chat header, then choose a file to inspect its unified diff. The right panel shows all local changes under the project folder, not just edits made by the agent. **Staged** compares the index to HEAD; **Unstaged** compares the working tree to the index. The same file can appear in both. Untracked files are compared to an empty file. Renames appear as deletion and addition. Conflicts use Git's diff output; binary files show Git's summary.

Use **Refresh** after external edits or expand the panel for more space. An open panel also refreshes when a chat turn finishes in the same folder. Git on `PATH` is required for worktrees and repository actions. Chat also works outside a repository.

### Edit a working file

In **Changes → Workspace**, select a change and click **Edit…**. The editor opens the current UTF-8 working file even for a staged diff. Use **Save file** or Cmd/Ctrl+S. It never stages or sends the file to an agent. Deleted files, binary data, links and files outside the task are not editable here.

Before replacing a file Namvan compares its contents with the version opened. If another edit is detected, your draft stays open. Copy it before discarding and reopening. The check is not a lock against concurrent writers. Saving uses a temporary file in the same directory, preserves ordinary Unix permission bits and normalizes mixed line endings as indicated. Extended metadata such as ACLs and custom attributes is not copied.

### Review a change

1. In **Workspace**, click a line number. Shift-click another to select a range. Enter a comment. **Save** keeps the excerpt, old and new line numbers and comment in this task's **Reviews** list until deletion or quit. Check **My edit** to identify your own lines. This is a manual label, not a Git operation.
2. **Review with Codex** or **Review with Claude** saves the selection and appends only those rows, the file path and your comment to a review request. Check the draft and send. Asking for a review does not restrict the agent's tools.
3. Use **Delegate…** on the reply to pass findings to Pi. **To Pi** on a selection or saved review can add the original excerpt and comment to the same draft. Send when ready.
4. Select **Reviews → Recheck** to compare the original selection with the current diff. Changed or moved lines keep the original quote. A match checks the excerpt, not the rest of the file or whether the issue is fixed.

Use the source menu next to **Changes** to switch between the entire **Workspace**, saved **Reviews**, **My edits** and individual agent turns. Turn views show only patches reported by the agent, not a before/after snapshot. Pi can report individual edits and Codex a combined turn patch. Claude's stream does not supply a unified patch here; use Workspace. A shell command or file write may have no patch. **New chat** clears that agent's turn views, not task reviews.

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
