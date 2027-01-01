# Changelog

## 0.2.1 (unreleased)

- Distribute Namvan under [GPL-3.0-only](LICENSE) with [section 7 terms](NOTICE.md) and a separate [trademark policy](TRADEMARKS.md). Preserve Tilik's [MIT notice](THIRD_PARTY.md#tilik-020) and include matching source in CI packages. Earlier copies through `d98fee3` retain their MIT permissions.
- Show the legal notices in `namvan --version`, `namvan about` and the UI help screen. `namvan -V` keeps the single-line version output.
- Replace the binary by rename on reinstall so a running daemon can keep using its original executable. Install and remove both shell completions under the selected `PREFIX`.
- Start a private session with `namvan start --private` or `Ctrl-B p`. Command arguments are no longer saved and screen snapshots now require `save_screen=yes`.
- `list` and `info` show program names without arguments, working directories or conversation IDs, including in JSON output.
- Choose saved conversations individually. Failed launches keep the original session available for retry.
- Keep pi dialogs waiting past the 20-second fallback timeout and resume pi in the directory where the conversation started, including after `cd` on macOS.
- Ignore Codex hooks from outside the session, use `--no-daemon` for bare Codex launches and resume, and keep the conversation directory after the shell moves.
- Submit Codex prompts with bracketed paste and Enter, wait past session startup, and distinguish Codex help from prompts that need input.
- Keep quiet `codex exec` jobs working without hooks. Do not treat their output as an interactive prompt or pass queued safe input to the shell when the job ends.
- Keep hooks, messages and child sessions tied to the original session across renames and name reuse. Detach children when their parent is removed.
- Cancel queued input when the conversation or foreground job changes and show the cancellation count in `list` and `info`.
- Ignore agent names in ordinary command arguments and discard the previous conversation ID when switching agents.
- Recover layout and session metadata from `recovery.json` and report save errors while retrying. Retire stale recovery metadata, repair snapshot and log permissions, and preserve unfinished snapshots if no committed copy is usable.
- Keep exit waits on the original process across renames, release waits on exit or disconnect, and stop polling by name.
- Keep the UI responsive during delayed list refreshes, restore the terminal on daemon disconnect and avoid repainting quiet panes for sidebar age updates.
- Keep colors and UTF-8 characters intact across partial reads and restore the original shell after joining a full-screen program. Redraw only changed rows during live output, speed up scrolling and handle a lone Escape without waiting for the idle poll.
- Reduce input delays in other panes during large `namvan read` requests and release each client's output buffer as soon as the socket accepts the queued data.
- Share process detection across sessions, check quiet shells less often and reuse prompt matches until the screen changes. On macOS, query only the daemon's process tree without spawning `ps` or splitting script paths at spaces.

## Initial import

- Namvan starts from the MIT-licensed Tilik 0.2.0 source. It uses its own command, socket, environment variables, agent integrations and runtime directory.
- Idle sessions no longer trigger periodic disk writes. `namvan prune` removes exited non-agent sessions without losing saved conversations.
- Rotate nonempty daemon logs at startup, avoid duplicate backups, and remove temporary font files on failure.
- Installing a package no longer starts an implicit release build. Uninstalling with `--purge` leaves unrelated files in place.

## 0.2.0 (upstream)

- Pi sessions are detected when pi is the session command or is started from a shell, including npm and standalone installs, and the sidebar labels them `pi`.
- `namvan agents setup` can install a pi extension that reports `working`, `waiting`, and `idle` through pi's documented events. The extension does nothing outside namvan and does not break pi if namvan is down. Setup, status, and doctor only mention agents that are installed.
- After a restart, namvan can resume a saved pi conversation with `pi --session` in the original working directory.
- `namvan send` and safe `--input` submit a pi prompt with Enter. `namvan wait` works with pi status.
- The collaboration guide can be loaded by pi from `~/.agents/skills`, and helpers can be started with `pi`.

## 0.1.0 (upstream)

First daily-use release.

- The sidebar no longer repeats the sessions label, and gap rows keep the sidebar background.
- Splitting a pane with no spare session starts a new shell in the new pane.
- Unfocused pane titles and the day theme use stronger contrast.
- Sessions, layout, and settings are saved atomically. After a daemon restart, the layout returns and namvan offers to resume Claude Code or Codex conversations. Other commands are not rerun.
- The UI forwards bracketed paste and a pane's mouse reporting, and keeps Shift-drag available for the terminal's own selection.
- A newer client refuses to talk to an older running daemon and asks for a restart.
- Added a user config file, `--version`, `namvan doctor`, shell completions, and a local install and uninstall script.
