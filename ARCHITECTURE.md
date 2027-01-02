# Architecture

`namvan` is one binary with three roles: a background daemon, a CLI client, and a full-screen UI. The daemon owns PTYs, session state, terminal screen models, mailboxes, and client connections. Clients speak a local framed protocol on a Unix socket. The UI is a protocol client. It does not embed a second session engine.

The optional [macOS desktop client](desktop/README.md) shares the Rust connection and framing code in `src/lib.rs` and `src/proto.rs`. It subscribes before listing sessions, refreshes on events and quiet read timeouts, and reconnects after disconnects. It never uses `watch` to populate the sidebar: that would resize a PTY.

`desktop/src/projects.rs` keeps projects and tasks in memory. Canonical folders get a new project ID on each reopen. Task IDs are never reused within a project. Each task starts independent Pi RPC and Codex App Server processes on demand, without the launching PTY's session identity. Commands and dialog responses carry both IDs; incoming events stay bound to the originating chat. Closing a project ends its scratch chats, not its PTYs.

`desktop/src/terminal.rs` opens a separate `attach` connection only on explicit selection. The session PID in the response must match before any output or input is forwarded. `Conn` keeps its buffered frames and remains the sole reader. A cloned socket writer handles input and resize frames under a fresh attachment ID. xterm.js consumes raw byte arrays, not independently decoded strings. Switching views closes the socket; a disconnect does not replay input or attach to a replacement session. New terminals take the active task's `cwd`, including a linked worktree when selected. Task grouping uses live PIDs only as display hints, cleared on exit or monitor disconnect.

The visible terminal cursor belongs to xterm.js. On macOS, WebKit can also animate the caret in its transparent helper textarea. `desktop/ui/terminalCaret.ts` suspends that hidden animation after input settles, without polling, moving focus, or changing the system cursor preference. It skips active composition and selections.

Model discovery reuses each chat's process. `desktop/src/models.rs` projects display fields and wire IDs, not raw provider definitions. Pi confirms `set_model` before another prompt. Codex accepts the selected model on thread and turn requests. The webview reads user-selected files at send time, appending UTF-8 files as named JSON data and sending images as Pi image blocks or Codex image data URLs.

`desktop/src/codex.rs` initializes a private stdio connection and checks the working directory and ephemeral flag returned by `thread/start` before sending the first prompt. Subsequent turns reuse that thread. Acknowledgements and message items are not turn completion. The Rust client matches thread, turn and server request IDs, handles `turn/interrupt`, and projects visible text, tool status and questions rather than passing raw RPC to the webview.

Codex `agentMessage.questions` with asynchronous delivery are not RPC requests. They remain actionable after `turn/completed`, independent of blocking dialogs. The webview sends selected answers as ordinary text on the next turn and clears the choices on acceptance. Dismissal is local and sends nothing.

`desktop/src/git.rs` reads NUL-delimited Git status scoped to the selected folder. The panel requests individual patches by literal path, without optional index writes, external diff drivers or text conversion. Untracked previews recheck the path against Git's untracked, non-ignored files before using `diff --no-index`. Each task binds its chats, terminal launches and Git operations to one canonical directory. Creating a linked worktree starts a new branch at HEAD and preserves the project-relative subdirectory. Ending the task never removes the checkout.

`desktop/ui/diff.ts` groups unified diff runs, then extracts just the selected rows and their two-sided coordinates for a review. Notes and explicit **My edit** markers belong to the task. Rechecking compares the original coordinates and text in the same file and Git view. Hand-offs append to a specific chat draft; only sending uses the agent protocol.

The workspace diff is not an attribution log. Pi edit tool patches accumulate in order; Codex `turn/diff/updated` replaces the current turn aggregate. Not all tools report patches. Pi usage is per assistant message, Codex totals are cumulative per thread, and Codex rate windows are account notifications. There is no repository snapshot per turn, provider polling or new on-disk history.

`desktop/src/git/actions.rs` separates file staging, index commits, pushes and GitHub PRs. Staging checks a literal path and the displayed patch. Commit plans include the entire staged path and object list, including modes, and reject paths outside the visible project. The client rechecks the plan before execution; this is not a lock against concurrent writers. Push uses the reviewed commit and an explicit branch refspec. PR creation checks the remote head and invokes `gh` with explicit repository and branches.

## Process model

1. A client resolves the runtime directory (`--home`, `NAMVAN_HOME`, or `~/.namvan`).
2. If the socket is down, the client takes `start.lock`, spawns `namvan daemon start --foreground` in a new session, and waits for the socket.
3. The daemon binds `namvan.sock`, writes `namvan.pid`, and runs a single-threaded `poll` loop.
4. Session processes are children of the daemon, each with its own PTY. They survive client exit.
5. `namvan` with no arguments opens the UI on the current terminal. The UI uses one control connection for list, start, rename, stop, close, history, and layout, and one watch connection for each visible pane.

The daemon is Linux/macOS only. It uses `posix_openpt` / `grantpt` / `unlockpt`, `poll`, and Unix sockets. Peer uid is checked with `SO_PEERCRED` on Linux and `getpeereid` on macOS.

## Socket

Path: `$NAMVAN_HOME/namvan.sock` (default `~/.namvan/namvan.sock`).

Access control:

- runtime directory `0700`
- socket `0600`
- accepted connections whose peer uid is not the daemon uid are dropped

## Framing

After connect, the daemon writes the line `NAMVAN 1\n`. The client writes the same line. After that handshake, every message is a frame:

```text
u32be payload_len
u8    kind
u8    payload[payload_len]
```

`payload_len` is at most 4 MiB.

| Kind | Value | Payload |
| --- | --- | --- |
| Request | 1 | UTF-8 JSON object |
| Response | 2 | UTF-8 JSON object |
| Event | 3 | UTF-8 JSON object |
| PTY out | 4 | raw bytes from a session |
| PTY in | 5 | raw bytes to the watched or attached session |
| Resize | 6 | `u16be rows` + `u16be cols` |
| Detach | 7 | empty |
| Screen | 8 | binary terminal snapshot |

JSON uses objects, arrays, strings, integers, booleans, and null. Floats are rejected.

Every request carries an integer `id` and a string `op`. Every response echoes `id` and sets `ok`. Failures set `ok` to false and `error` to a string.

## Operations

| `op` | Purpose |
| --- | --- |
| `ping` | Liveness; returns daemon `pid` and session count |
| `start` | Create a session. Fields: `name`, `cmd` (string array), optional `parent`, `cwd`, `cols`, `rows`, `private` (boolean, inherited from a private parent) |
| `resume` | Start one restored conversation by `name`. Replace the saved record only after successful process setup and exec. |
| `list` | All sessions |
| `info` | One session by `name` |
| `read` | Recent raw output. `name`, optional `max_bytes`. Response `data_b64` |
| `send` | Write `data_b64` or `data` to `name`. Optional `raw=true` skips agent-specific paste and Enter formatting. |
| `attach` | Become the interactive client for `name`. Optional `rows`, `cols` |
| `follow` | Stream live PTY output for `name` without taking input |
| `watch` | UI attach. Resizes the session, replies, then sends a `Screen` snapshot. Later PTY output is sent as PTY-out frames |
| `screen` | Plain text of the current terminal screen |
| `history` | Terminal scrollback. `name`, `offset`, `count`. Replies, then sends a `Screen` frame of those lines |
| `rename` | `name` and `new_name` |
| `stop` | Stop a session. `name`, optional `force` |
| `shutdown` | Stop sessions and exit the daemon |
| `msg_send` | `from`, `to`, `body`, `deliver` = `mailbox` or `input`. Optional `safe` queues input until the target is quiet |
| `msg_recv` | `session`, optional `wait_ms`. Response `message` or null |
| `status` | `session`, `state` = `working` \| `waiting` \| `idle` \| `done`. Optional `source` = `manual`, `hook`, or `fallback` |
| `seen` | Clear the unread marker for `name` |
| `wait_status` | Hold the response until `name` reaches `status`, exits, or `timeout_ms` expires |
| `wait_exit` | Wait for the process in `name` to exit, not an agent's `done` report. Returns `exit_code` (null for a restored record). Optional `timeout_ms` |
| `subscribe` | Keep the connection open and receive events |
| `layout_get` | Return the saved tab and pane tree, or null |
| `layout_set` | Replace the saved layout after validating it |
| `close` | Remove an exited session and drop it from the layout |
| `prune` | Remove exited sessions with no agent or agent session id, update the layout, and return the `removed` count |

Session records include `name`, `pid`, `state`, `status`, `exit_code`, `parent`, `private`, `cmd`, `cols`, `rows`, `mailbox`, `unread`, `status_source`, `agent`, `has_agent_session`, `restored`, `age_secs`, and `status_secs`. The response `cmd` array contains only the program basename or `[private]`. The directory and conversation ID stay in the daemon. Responses can include a `state_warning` if a save failed or the metadata copy was used.

A successful `start` injects `NAMVAN`, `NAMVAN_SESSION`, `NAMVAN_SESSION_ID`, `NAMVAN_PARENT`, `NAMVAN_HOME`, and `NAMVAN_SOCK` into the child. Session and parent names are launch-time labels. Each PTY launch gets a fresh, memory-only `NAMVAN_SESSION_ID`. For implicit actions the client sends `{"origin":"<id>"}` instead of a string in `start.parent`, `info.name` (whoami), `status.session`, `msg_send.from` or `msg_recv.session`. The daemon resolves this reference to a running session while processing that request. An expired reference fails without falling back to a name. Explicit string fields still address names. The ID prevents accidental misrouting, not access by other clients of the same uid.

## Terminal state

Each session has a terminal model beside the raw byte ring. PTY output is applied to that model as it arrives. The model keeps:

- a cell grid with character, width, foreground, background, and attributes
- cursor position and visibility
- the alternate screen used by full-screen programs
- application cursor mode
- scrollback lines, capped by line count and a byte budget

A `watch` client receives the current grid as a `Screen` frame, then live bytes. Each pane keeps its terminal parser across reads, including partial UTF-8 and escape sequences. When an application leaves the alternate screen, the daemon sends the restored primary grid after the live bytes. A client that joined on the alternate screen never saw the original grid or its saved cursor.

Resize updates the PTY and the model. When the new height still contains the cursor, the top of the screen is kept and blank or trailing rows are dropped from the bottom. Watch clients then receive a fresh snapshot.

The model answers cursor-position reports by writing the reply back to the PTY, so programs that query the terminal keep working while no UI is attached.

## Attach, follow, and watch

After a successful `attach` response, the daemon replays raw scrollback as PTY-out frames, then live output. The client sends PTY-in, resize, and detach frames. Only one attach client may own a session. If that client disconnects, the session keeps running.

`follow` is read-only. `read --follow` uses it.

`watch` is the UI path. Several watchers may observe a session. Watch does not replay raw bytes. Detach, or closing the watch connection, leaves the session running.

While attached, ordinary requests on that connection are rejected. The UI avoids that by keeping control requests on a separate connection.

## UI

The UI draws a tab bar, a framed sidebar, framed panes, and a short footer. The default sidebar is 30 columns. Each pane's session is resized to the inside of its frame, with one column of padding on each side. `Ctrl-B` is the prefix for session and layout commands. Unprefixed keys go to the focused pane. The sidebar groups attention, running sessions, and exited sessions, keeps children under their parent, and spells out the status word.

A layout is a list of tabs. Each tab is a tree of splits and session leaves, at most 8 tabs and 4 panes. `layout_get` and `layout_set` store that tree in daemon memory. Rename, close, and prune update it. The tree survives UI detach and is restored from the saved state after a daemon restart. The UI opens one watch per visible pane and sends keys only to the focused pane.

The sidebar can be collapsed, widened, or narrowed. Below 64 columns it hides. Night and day themes recolor chrome and default pane colors. Overlays share one frame, padding, title, and key footer. Mouse clicks select tabs, sessions, and panes. Right-click opens a menu clamped to the screen. Dragging a split or the sidebar edge resizes it.

The UI polls for session changes every 500 ms without blocking input on the reply. A synchronous command on the control connection supersedes an outstanding list refresh. A disconnected daemon ends the UI even if no panes are open. In live mode a change to an elapsed-time label redraws only the visible sidebar. The UI compares terminal rows once per batch of watch frames and paints changed rows and the cursor. Layout changes and overlays still use a full redraw. An incomplete key sequence shortens the next poll to the remaining part of the 40 ms input window, so a lone Escape need not wait for the idle poll. Scroll mode asks the daemon for history lines and paints those cells. Leaving scroll mode returns to the live grid.

The UI requires a terminal. It is not a separate binary.

## Messaging and status

Each session has a bounded mailbox. `msg_recv` pops the oldest message. If `wait_ms` is greater than zero and the mailbox is empty, the daemon holds the response until a message arrives, the wait expires, or the session exits.

`deliver=input` writes the body to the target PTY and does not enqueue a mailbox message. With `safe` set, the daemon holds that input until the user has not typed for 700 ms and any detected agent is `waiting` or `idle`. A new conversation, agent change or `done` cancels the queue. Private sessions retain only a transient comparison tag for the conversation ID. The daemon compares the foreground group, member PIDs and executable paths at enqueue and before each write, including retries after short writes. A changed or unidentifiable recipient cancels delivery. The session reports a `cancelled_input` count, never the discarded text. PTY writes are not atomic with process changes. `--force` skips the queue.

Renaming a parent updates its children's links. Closing or pruning it removes those links. When a child exits with its parent still present, the daemon enqueues a mailbox message on the parent:

```json
{"kind":"child_exit","from":"child","to":"parent","body":"child 'child' exited with code 0"}
```

Status is stored on the session and shown by `list` and the UI. Process exit sets status to `done` and marks the session unread. Selecting a session in the UI sends `seen`.

## Agent detection

Per-agent modules map official hook events onto namvan status:

- `src/agents/claude.rs` for Claude Code
- `src/agents/codex.rs` for Codex, including the legacy `notify` payload `type: agent-turn-complete`
- `src/agents/pi.rs` for pi extension events and process names
- `src/agents/detect.rs` for process-tree and screen fallback
- `src/agents/setup.rs` for opt-in hook and extension installation

`namvan hook claude`, `namvan hook codex`, and `namvan hook pi` are the commands those integrations run. They need `NAMVAN_SESSION`, send `status` with `source=hook`, print nothing, and exit 0 if the payload, session, or daemon is missing.

Claude mappings include `UserPromptSubmit` and tool events as `working`, `PermissionRequest` and attention notifications as `waiting`, `Stop` as `idle`, and `SessionEnd` as `done`. Codex mappings follow the same shape, with `PermissionRequest` as `waiting` and `Stop` as `idle`. Pi mappings use `before_agent_start`, `agent_start`, and `tool_execution_start` as `working`, `ui_prompt_start` as `waiting`, and `agent_settled` as `idle`. When pi is the session command, its exit marks the session `done`.

A Codex hook can run in a separate POSIX session from the process that launched it. `namvan hook codex` gets `hook_sid` from the launcher's session ID, not from the hook payload. The daemon ignores the report unless that ID matches the live PTY leader created by `setsid`. This prevents a detached app server from assigning another client's ID or status to the session whose environment it inherited. It is not an access control boundary against same-user socket clients. Bare Codex launches and constructed resumes use `--no-daemon`.

Pi's `ui_prompt_start` opens a `waiting` span until the next status report (normally `ui_prompt_end`) or exit. When pi is a separate foreground job inside a shell, the daemon remembers its process group so a killed job can release the wait without a closing hook. Other hook reports take precedence over fallback for 20 seconds.

The daemon classifies the executable or a supported interpreter's script at startup, then drops the arguments. Process scans use the same rule, not arbitrary matches in argument text. When a shell needs fallback detection, the first lookup in a 500 ms sweep reads `/proc` on Linux. On macOS it walks the daemon's descendants with `proc_listchildpids` and reads argument boundaries directly with `KERN_PROCARGS2`, without starting `ps`. The kernel buffer can also contain environment data. Detection uses the argument count, then clears the scratch buffer after each process. All sessions share the resulting PID-to-agent map. Quiet shells are probed together every five seconds; input, output and pending status waits trigger the faster check. For interactive agents the prompt match is cached until output or a resize changes the screen. A permission phrase means `waiting`; otherwise output within six seconds means `working`, then `idle`.

The fallback recognizes `exec` and `e` in the Codex subcommand position, including after `--no-daemon`. The mode is transient: both modes are still `codex` in responses and saved metadata. An exec job stays `working` regardless of screen text or silence. A shell may have started a new job since the last sweep, so the daemon checks for exec before accepting safe input or immediately satisfying an idle wait on a seemingly ready shell. Safe input never drains into a detected exec job. Switching into or out of exec mode cancels pending input even when the agent name is unchanged. Explicit submissions, raw input and mailboxes do not use this queue.

Hook setup is never automatic. `namvan agents setup` runs only for agents on `PATH`. It merges hook groups into the user Claude settings and Codex `hooks.json`, and writes the pi extension under the pi agent directory. It backs up each file it changes, and does not remove hooks or extensions the user already had. `namvan agents uninstall` removes only commands that contain the namvan hook marker and a pi extension that contains the namvan marker.

A session started with a parent may have at most 8 live children. `namvan wait NAME` uses `wait_exit`; `--until STATUS` uses `wait_status`. Both register once on the session, survive a rename and release their pending requests on disconnect. Process exit resolves exit and `done` waits and fails other status waits. An idle wait cannot complete while safe input is queued. Programmatic input is formatted once at delivery: Codex receives a bracketed paste followed by Enter when paste mode is on, and pi receives a carriage return. After submission the previous idle status has a short grace period. Codex `SessionStart` reports carry `initial=true` and count as working, not completion, when a submission is outstanding.

## Events

A client that sends `subscribe` receives event frames for the life of the connection:

| `event` | When |
| --- | --- |
| `session_started` | A session was created |
| `session_exited` | A session process exited |
| `session_status` | A session reported a new status |
| `session_renamed` | A session was renamed |
| `message` | A message was sent |
| `daemon_stopping` | The daemon began shutdown |

Attach and follow clients also receive `session_exited` for the session they are watching.

## Memory bounds

| Resource | Cap |
| --- | --- |
| Raw scrollback per session | 512 KiB by default, `NAMVAN_SCROLLBACK_BYTES` |
| Terminal history per session | 2000 lines and 4 MiB by default |
| Client outbound queue | 2 MiB; overflow disconnects that client |
| Client inbound buffer | 4 MiB + 16 bytes |
| PTY input queue per session | 64 KiB |
| Mailbox | 32 messages and 32 KiB of bodies |
| Sessions / clients | 32 / 32 |
| Live children per parent | 8 |
| Queued safe input messages | 8 |

Scrolling moves the affected grid rows in one copy. History accounts for the cell bytes of each line as it enters or leaves the queue, including lines saved at earlier widths.

A `read` response encodes the raw tail as base64. The JSON writer copies unescaped spans together. An empty client queue takes ownership of the encoded frame. If a write is partial, later frames follow the unsent bytes in order. Draining the queue releases its allocation even if the connection stays open. The system allocator may keep those pages for reuse.

The daemon always drains PTY output into the raw ring and the terminal model, even if no client is reading. Each poll cycle reads at most 32 KiB from one PTY so a flood cannot starve other clients. A stalled client fills its outbound queue and is disconnected. The session continues.

## Extending

Keep the daemon core as the owner of PTYs, sessions, terminal state, and the socket. Add a feature as a client that:

1. Connects to the socket and completes the `NAMVAN 1` handshake.
2. Sends requests, watches a session, or `subscribe`s and reads events.
3. Uses an origin reference from `NAMVAN_SESSION_ID` for implicit actions when it runs inside a session.

Unknown ops already return an error, so old clients stay compatible if they ignore unknown response fields.

## Saved state

The daemon checkpoints session starts, exits, renames, removals and layout changes immediately. A timer batches agent and size changes and checks for new screen output and agent working-directory changes (`/proc` on Linux, `proc_pidinfo` on macOS). The daemon binds the directory when a new conversation ID arrives and stops sampling the shell for that ID. An agent change through a hook or process detection invalidates the old ID and directory together. It prefers the absolute `cwd` from a matching Codex hook when available. The daemon skips idle checkpoints and does not replace a byte-identical snapshot.

Version 2 of `$NAMVAN_HOME/state.json` stores non-private session names, program basenames, sizes, parent relationships and the corresponding layout. Only agent sessions include the directory and conversation ID. `save_screen=yes` additionally saves up to 16 KiB of screen text per non-private session. The default is off. A metadata-only `recovery.json` mirrors the same sessions, not earlier revisions. Both files use a fresh `0600` temporary file, flush and atomic rename. Identical snapshots and reused daemon logs have their permissions checked too. When metadata changes, the daemon retires the stale recovery copy after flushing the new primary and before publishing it. If recovery is the only usable file, it stays until the primary is published. Save failures are reported and retried; `close` and `prune` return an error after an incomplete save even if the in-memory removal succeeded. Startup validates the session list and layout before discarding stale temporary files. Unreadable or unsupported versions are not silently replaced.

On startup the daemon imports legacy snapshots without retaining argv. Restored sessions start as exited. `resume` only constructs `claude --resume`, `codex resume --no-daemon`, `pi --session` or `pi --resume`. An exec failure is reported over a close-on-exec socket so the original record remains available for retry.

Screen snapshots still begin with the same header. Flag bit 8 means bracketed paste is on. A trailing `u16` after the cells is the pane mouse mode. Older readers that stop after the cells still decode the screen.

The handshake stays `NAMVAN 1`. `ping` also returns the daemon version. A client whose version does not match refuses to continue and asks for a daemon restart.

Windows, remote machines, and a plugin system are out of scope.
