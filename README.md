# Namvan

`namvan` is a small local daemon, CLI, and full-screen terminal UI for running several command-line programs in real PTYs. Sessions keep running when the UI detaches. The UI is a client of the same Unix-socket protocol as the CLI.

Linux and macOS. The daemon, CLI, and terminal UI share one binary. Their only external Rust crate is `libc`.

The optional [Namvan Desktop prototype for macOS](desktop/README.md) connects to the same daemon for interactive terminals. Organize temporary Pi and Codex chats by task, work in parallel Git worktrees, review selected lines and hand off replies between agents. The desktop client has its own build and dependencies.

Namvan is free software under [GNU GPL version 3 only](LICENSE), with [additional terms](NOTICE.md) for attribution, origin, publicity and trademarks. See [License and trademarks](#license-and-trademarks).

## Quick start

With Rust and Cargo installed, run the UI from the repository root without installing Namvan:

```sh
cargo run --locked
```

Press `Ctrl-B` then `n` to start a session and `Ctrl-B` then `d` to detach. Sessions keep running. Run the same command again to reconnect. For the CLI examples below, use `./target/debug/namvan` in place of `namvan`.

### Install for your user account

From source, build with `cargo build --locked --release` first. If you already have an unpacked binary package for your platform, skip the build. From the repository or package root:

```sh
./install.sh
```

The installer copies the packaged binary or `target/release/namvan` to `~/.local/bin/namvan`, installs bash and zsh completions and puts the license and notices in `~/.local/share/doc/namvan`. It does not compile anything or start the daemon. Add `~/.local/bin` to `PATH` if needed, then run `namvan doctor` and open the UI with `namvan`.

You can reinstall the same version while the daemon is running. The installer replaces the binary without restarting the daemon. To install elsewhere, use the same `PREFIX` for installation and removal, for example `PREFIX="$HOME/tools" ./install.sh` and `PREFIX="$HOME/tools" ./uninstall.sh`. This moves the install paths for both the binary and shell completions, not the runtime directory.

`./uninstall.sh` removes the binary, completions and installed license documents but keeps saved sessions and settings. To remove optional integrations too, run `namvan agents uninstall` and `namvan guide uninstall` before removing the binary.

To discard saved state, finish your sessions, run `namvan daemon stop`, then `./uninstall.sh --purge`. Purge refuses to run while the daemon socket exists. It removes known Namvan files, leaves unrelated files in place and removes the default directory only if empty. If you use a custom runtime directory, set `NAMVAN_HOME` for both commands. Purge leaves a custom directory untouched if it has no `namvan.log`.

## Runtime directory

By default the daemon keeps its socket, pid file, lock, log, saved state, and settings in `~/.namvan`. To override it, point `--home DIR` or `NAMVAN_HOME` at a dedicated directory. Namvan sets the directory mode to `0700` and the socket mode to `0600`. Connections from another uid are rejected.

The UI and session commands start the daemon on demand. `namvan doctor` and `namvan daemon status` can check it without starting it. If the client and daemon versions differ, finish live work before running `namvan daemon stop`: it stops all sessions.

## Full-screen UI

The tab bar names each tab, fills the active tab, and ends with `+`. The sidebar title is `sessions`. Items use two lines: the name, then a muted status and agent. Children stay indented under their parent. Every pane has a thin frame and a title in that frame. The focused pane uses the accent color. An unfocused title stays readable. The footer stays short: mode, session, `Ctrl-B commands`, and `? help`.

Keyboard:

| Keys | Action |
| --- | --- |
| Type normally | Send keys to the focused pane |
| `Ctrl-B` then `n` | Create a session |
| `Ctrl-B` then `p` | Create a private session that Namvan will not save |
| `Ctrl-B` then `j` / `k` | Next / previous session |
| `Ctrl-B` then `a` | Jump to the next session that is waiting or unread |
| `Ctrl-B` then `r` | Rename the selected session |
| `Ctrl-B` then `x` | Stop the selected session, after confirmation |
| `Ctrl-B` then `X` | Close an exited session and remove it from the list |
| `Ctrl-B` then `[` | Scroll history. `k` / `j` or Page Up / Page Down move. `Esc` returns to live output |
| `Ctrl-B` then `c` | New tab |
| `Ctrl-B` then `%` | Split the focused pane side by side |
| `Ctrl-B` then `"` | Split the focused pane stacked |
| `Ctrl-B` then `o` | Focus the next pane |
| `Ctrl-B` then `w` | Close the focused pane, or the tab if it is the last pane |
| `Ctrl-B` then `{` / `}` | Resize the split |
| `Ctrl-B` then `b` | Collapse or expand the sidebar |
| `Ctrl-B` then `<` / `>` | Narrow or widen the sidebar |
| `Ctrl-B` then `t` | Switch between the night and day themes |
| `Ctrl-B` then `:` | Command palette |
| `Ctrl-B` then `?` | Help overlay. Scroll with `j` / `k` to About Namvan for license information |
| `Ctrl-B` then `d` or `q` | Detach. Sessions keep running |

If a split has no spare session, namvan starts a new shell in the new pane.

Click a tab, the `+` button, or a sidebar row. Click a pane to focus it. Right-click opens a menu. Drag the sidebar edge or a split to resize. The mouse wheel enters scrollback, unless the focused program has asked for mouse reporting. In that case the wheel and clicks go to the program. Hold Shift to use the terminal's own selection and copy. On a narrow terminal the sidebar starts collapsed; `Ctrl-B b` opens it again.

The day theme recolors the whole screen, including pane text that used the terminal default colors.

## Settings

Main settings live in `$NAMVAN_HOME/config`:

```
theme=night
icons=unicode
confirm_stop=yes
sidebar=30
shell=
resume=ask
save_screen=no
```

`theme` is `night` or `day`. `icons` is `unicode` or `nerd`. `shell` is the command used when a new session has an empty command; empty means `$SHELL`. `resume=ask` offers to resume saved Claude Code, Codex, and pi conversations after a restart. `resume=no` skips that prompt. The settings panel still writes this file. An older `ui.conf` is still read.

## Privacy and recovery

By default Namvan saves session names, program names, pane sizes and layout in `$NAMVAN_HOME/state.json`, **not** command arguments or terminal text. Agent sessions also keep their working directory and conversation ID for resume. `namvan list` and `namvan info`, including `--json`, do not show arguments, paths or conversation IDs. Choose session names you are comfortable displaying.

For a session that should not survive a daemon restart, use `Ctrl-B p` or:

```sh
namvan start --private --name scratch -- sh
```

Namvan excludes private sessions, their child sessions and their panes from both saved files. Detach still works. This is not isolation: clients running under your account can still access live sessions. Shell history, agent transcripts and files written by other programs are outside Namvan's control.

To restore screen text, set `save_screen=yes` in the config before starting the daemon. This can store sensitive output in plain text (up to 16 KiB per non-private session). A running daemon reads this option on its next start. With the default setting, upgrading from 0.2.0 discards saved screen text and command arguments on the first successful save. Stop the previous daemon only after finishing live work.

`recovery.json` stores a second copy of current metadata without screen text. If the primary snapshot is missing or malformed, Namvan can restore from this copy. If neither existing file is usable or only unfinished snapshots remain, startup fails instead of overwriting them. Preserve both files and any `state.tmp` or `recovery.tmp` files, run `namvan doctor`, then restore a known good copy. Namvan cleans up abandoned temporary files after validating a committed snapshot.

If `close` or `prune` removes sessions in memory but cannot finish saving, it returns an error. When `state.json` is current but the recovery write fails, the obsolete copy is no longer available for recovery. Check `namvan daemon status` or the UI while the daemon retries.

Use `namvan list` to review sessions. `namvan prune` removes exited sessions except those with an agent or saved agent ID. This discards their saved screens and removes their panes. Use `namvan close NAME` to remove a specific exited session, including a conversation.

When the background daemon starts, a nonempty `namvan.log` becomes `namvan.log.previous`, replacing the previous diagnostic log. Agent setup and guide installation reuse identical backups rather than making a new copy of the same contents.

After a restart, saved sessions come back as exited. No command is rerun automatically. The UI asks about each saved agent conversation separately: `y` resumes it, `n` skips it and `Esc` skips the rest. Skipped conversations stay available. Resume runs `claude --resume`, `codex resume --no-daemon`, or `pi --session` in the saved directory, using the recorded session ID when available. Without an ID, pi uses `pi --resume`. If the directory or executable is unavailable, fix it and retry:

```sh
namvan resume NAME
```

### Sharing diagnostics

For a public issue, include `namvan --version`, your OS and a minimal example with dummy data. `namvan doctor`, `namvan whoami` and `namvan agents status` can print local paths. Redact them before sharing. Keep your runtime directory, agent backups and raw terminal output private.

## Font

The UI is spaced for OpenMono Nerd, where every glyph is one cell. A terminal program cannot change the terminal font. `namvan font` prints the official download and the settings for Ghostty, kitty, WezTerm, Alacritty, and iTerm2. `namvan font install` downloads that release and installs it for the current user. The font is not embedded in the namvan binary.

The default status marks are a safe Unicode set. Set `icons=nerd` in the config file, or switch icons in the settings panel, to use the Nerd icon set. Waiting stays `!` in both sets.

## Agent status

Claude Code, Codex, and pi sessions can update `working`, `waiting`, `idle`, and `done` without a manual `namvan status` call.

```sh
namvan agents setup
namvan agents status
namvan agents uninstall
```

`setup` only touches agents that are installed. It adds namvan hook commands to `~/.claude/settings.json` and to `$CODEX_HOME/hooks.json` or `~/.codex/hooks.json`. For pi it writes `<agent-dir>/extensions/namvan.js`, where the agent directory is `$PI_CODING_AGENT_DIR` or `~/.pi/agent`. It leaves existing hooks, extensions, and other settings in place, writes a backup beside each changed file, and can be run again without duplicating the namvan hooks. `uninstall` removes only the namvan hook groups and the namvan pi extension. Codex asks you to trust new hooks with `/hooks` before they run. `setup` and `doctor` do not create config or print notes for an agent that is not installed.

The hook command is `namvan hook claude`, `namvan hook codex`, or `namvan hook pi`. It reads the official JSON payload, including `session_id`, prints nothing, and exits successfully even if namvan is not running. The pi extension does nothing unless `NAMVAN_SESSION` is set, and it ignores errors if namvan is down.

For Codex, use `namvan start --name work -- codex` or type `codex --no-daemon` inside a shell. Namvan adds `--no-daemon` to a bare Codex launch and to resume, not to commands you type or commands with explicit arguments. Use a Codex CLI that supports this flag. A shared Codex server can inherit another session's environment. Namvan ignores hooks from outside the target terminal session and falls back to process and screen detection without recording an ID from those hooks.

If you used a shared Codex server with an older Namvan build, a saved ID could belong to another conversation. Skip any uncertain entry on restart and select the conversation yourself with `codex resume --no-daemon` in the intended directory.

Pi reports `working` while a run is in progress, `waiting` while an extension dialog is open, and `idle` when the run settles. If pi is the session command, its exit marks the session `done`.

When a hook reports a new conversation ID, Namvan saves its working directory with it. Later directory changes in that shell do not move the saved conversation. Switching agents clears the previous agent's ID and directory, even if the new agent reports no ID.

If hooks or the extension are not installed, namvan still looks for a `claude`, `codex`, or `pi` process in the session, including pi started from a shell and pi installed through npm or as a standalone binary. It then uses recent terminal output plus a few permission phrases on the screen. Hook reports take precedence for 20 seconds. A pi dialog is the exception: it stays `waiting` until the next status report or exit, even if the screen is quiet.

Without hooks, Namvan treats a detected `codex exec` (or `codex e`) as a running job, not an editor. Silence and prompt-like output do not make the job ready for input. `msg send --input --safe` stays queued and is cancelled when the job ends, not sent to the next reader. Mailbox delivery is unaffected.

If `codex exec` is the session command, use `namvan wait NAME` for its exit code. The session ends as `done`, not `idle`. If you launch it inside a shell, `wait NAME --until idle` can finish when the job returns to the shell. A plain `wait NAME` then waits for the shell itself to exit.

`namvan send` and `namvan msg send --input` submit interactive Codex and pi prompts with Enter. With Codex, Namvan uses bracketed paste when the terminal requests it. `send --no-enter` sends the original bytes. `namvan wait --until idle` waits for queued input and does not mistake Codex session startup for a finished turn.

## Collaboration guide

```sh
namvan guide
namvan guide install
namvan guide uninstall
```

`guide install` writes the skill for the agents that are installed: `~/.claude/skills/namvan/SKILL.md` for Claude Code, and `~/.agents/skills/namvan/SKILL.md` for pi and Codex. Pi loads that shared skill directory. `uninstall` removes a skill only if it still matches the shipped text, including an older copy under `~/.codex/skills/namvan/SKILL.md`. The guide shows how to start a helper with `pi`.

## CLI

`namvan --version` and `namvan about` show the version, copyright, license and links to the terms. Use `namvan -V` for just the version line. These commands do not start the daemon.

Start a process that reads one line, rename the session, then send it a message. `wait` prints the exit code. The output is still available until you close the session.

```sh
namvan start --name alpha -- sh -c 'read -r line; echo "received: $line"'
namvan list
namvan rename alpha beta
namvan send beta -- hello
namvan wait beta
namvan read beta
namvan close beta
```

`start` runs the command directly. Use `sh -c '...'` when you want a shell. If `--name` is omitted, the daemon assigns `s1`, `s2`, and so on.

Use `namvan screen NAME` to inspect the current screen or `namvan attach NAME` to interact with a running session (detach with `Ctrl-\`). `namvan stop NAME` stops just that session. See `namvan --help` for all commands.

Sessions keep running when the client detaches, exits, or is killed. A daemon restart ends those processes and restores only non-private sessions as exited records.

`namvan wait NAME` follows the original session across renames and prints its process exit code. `wait NAME --until done` can finish earlier if an agent reports `done` while its shell is still running. Waiting for an unreachable status fails when the process exits. `msg recv --wait` can still read queued messages after exit, but stops waiting once the mailbox is empty.

### Inside a session

`NAMVAN_SESSION` and `NAMVAN_PARENT` are names **at launch**. Use `namvan whoami` for current names. Hooks, status, the default parent and the default mailbox sender and receiver follow `NAMVAN_SESSION_ID` across renames. An explicit name such as `--session NAME` addresses whoever owns that name now. Closing or pruning a parent detaches its children without changing their privacy.

Each session also gets `NAMVAN_HOME` and `NAMVAN_SOCK`. If `TERM` is unset or `dumb`, the session gets `xterm-256color`. If `COLORTERM` is unset, the session gets `truecolor`.

```sh
namvan whoami
namvan status working
namvan start --name child -- sh -c '...'
namvan msg send parent -- hello
namvan msg recv --wait
namvan msg send child --input -- ping
```

Mailbox delivery is the default. `--input` queues text until the target is quiet and any detected agent is waiting or idle. Success means queued, not delivered. Namvan cancels pending text if the agent finishes, the conversation changes or the foreground job no longer matches. `list` and `info` show the cancellation count. These checks cannot recall bytes already written to a PTY. Prefer the mailbox for sensitive messages. `--force` skips the queue.

## Limits

- 512 KiB of raw output per session, override with `NAMVAN_SCROLLBACK_BYTES`
- 2000 terminal history lines per session, override with `NAMVAN_SCROLLBACK_LINES`
- 4 MiB terminal history budget per session, override with `NAMVAN_SCROLLBACK_LINE_BYTES`
- 2 MiB outbound queue per client; a client that stops reading is disconnected
- 32 mailbox messages and 32 KiB of mailbox bodies per session
- 32 live sessions and 32 clients
- 8 live child sessions per parent
- 8 queued safe input messages per session

## Development

Development and test builds share `target/` and keep incremental compilation without debug symbols. On macOS, use `taskpolicy -b` to run Cargo at background priority. For example, to check the code and run one focused test:

```sh
taskpolicy -b cargo fmt --check
taskpolicy -b cargo check --locked --all-targets
taskpolicy -b cargo test --locked --test release storage_prune_keeps_live_sessions_and_saved_conversations
du -sk target
df -k .
```

On Linux, omit `taskpolicy -b`. The disk checks do not start a build. Reuse the same working directory and its build cache across edits.

CI runs formatting, Clippy and the full test suite (`cargo test --locked`), including the stalled-client stress test. While the repository is private, pushes to `main` and pull requests use Linux. A manual CI run also tests macOS. Public repositories run both automatically. Select **Build release packages** on a manual run to build Linux and macOS packages without publishing a release. Before upload, `scripts/test_package.sh` unpacks each archive and tests installation, bash and zsh completions, reinstallation with a live session, recovery after uninstall, and selective purge. The packages are available as run artifacts.

### Checking changes before sharing them

Use Python 3 and [Gitleaks](https://github.com/gitleaks/gitleaks) (on macOS, `brew install gitleaks`). From the repository root:

```sh
python3 scripts/scan.py staged      # Git index and local commit identities
python3 scripts/scan.py history     # index, all fetched history, branches and tags
python3 -B scripts/test_scan.py     # synthetic checks, no private data needed
```

For the solo workflow, stage and review the intended changes, then run `scripts/ship.sh "Commit subject"` with an optional second argument for the body. This checks the index and message, commits, scans history and runs `git push` only if the scan passes. A history failure leaves the commit local. Plain Git commands do not invoke this helper.

The scanner checks whole blobs, names, messages and identities. It flags likely credentials, non-public email addresses, personal home paths, Indonesian mobile numbers, sensitive file types and content it cannot read as UTF-8. Use a GitHub noreply commit address to keep personal mail out of history. Reports identify a rule and a Git object rather than quoting the match. To locate a blob locally, use `git rev-list --objects --all` or `git ls-files --stage`.

Keep runtime data outside the repository. `.gitignore` helps prevent accidental staging, but the scanner also checks paths in the index and history, including files added by force or deleted later. It flags `.namvan/`, `state.json`, `recovery.json`, their `state.tmp` and `recovery.tmp` files, Namvan logs, and backups ending in `.namvan-bak-<digits>` even when the contents look harmless.

For additional private terms, use `.git/info/private-patterns` (one literal per line, `#` starts a comment). Never commit this list. CI can use the optional repository secret `NAMVAN_PRIVATE_PATTERNS` in the same format on trusted `main` runs. Pull requests and other branches use only public rules.

CI scans the fetched history before tests and packaging, checks pull request titles and descriptions, and repeats the scan weekly. CI runs **after** a push: if a real credential has already left your machine, revoke or rotate it. Deleting a file in a later commit does not remove the original from history.

## Protocol

See [ARCHITECTURE.md](ARCHITECTURE.md) for the socket protocol, screen snapshots, and saved state.

## License and trademarks

Copyright © 2026-2027 Debi Kurnia (Namvan contributions).

You may modify and redistribute Namvan under [GNU GPL version 3 only](LICENSE) (`GPL-3.0-only`), with the additional terms in [NOTICE.md](NOTICE.md). Namvan comes without warranty, to the extent permitted by law. Each CI package includes the corresponding source in `source.tar.gz`.

If you distribute a modified version, mark it as modified, give credit as described in the notice and use distinct branding. The [Namvan name and logo](TRADEMARKS.md) are covered separately. The GPL permits commercial use and redistribution.

Namvan is based on Tilik 0.2.0. Its original MIT notice and the Rust and `libc` notices are preserved in [THIRD_PARTY.md](THIRD_PARTY.md).
