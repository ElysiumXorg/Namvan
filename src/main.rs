// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

mod agents;
mod b64;
mod client;
mod completions;
mod daemon;
mod doctor;
mod guide;
mod json;
mod layout;
mod limits;
mod paths;
mod persist;
mod proto;
mod pty;
mod ring;
mod sys;
mod term;
mod ui;

use crate::client::Conn;
use crate::json::Value;
use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process;

// Shared with the About section of the terminal help screen.
const LEGAL_NOTICES: &str = concat!(
    "Copyright © 2026-2027 Debi Kurnia\n",
    "Based on Tilik 0.2.0 (MIT).\n",
    "License: ",
    env!("CARGO_PKG_LICENSE"),
    " with section 7 terms.\n",
    "Free to modify and redistribute under those terms.\n",
    "NO WARRANTY, to the extent permitted by law."
);

fn main() {
    sys::ignore_sigpipe();
    let mut args: Vec<String> = env::args().skip(1).collect();
    let mut home_flag: Option<PathBuf> = None;
    if args.first().map(|s| s.as_str()) == Some("--home") {
        if args.len() < 2 {
            fail("--home requires a directory");
        }
        home_flag = Some(PathBuf::from(args[1].clone()));
        args.drain(..2);
    }
    if args.first().map(|s| s.as_str()) == Some("-h")
        || args.first().map(|s| s.as_str()) == Some("--help")
        || args.first().map(|s| s.as_str()) == Some("help")
    {
        print_help();
        return;
    }
    if matches!(
        args.first().map(String::as_str),
        Some("-V" | "--version" | "version" | "about")
    ) {
        println!("namvan {}", env!("CARGO_PKG_VERSION"));
        if args[0] != "-V" {
            let repo = env!("CARGO_PKG_REPOSITORY");
            println!("{LEGAL_NOTICES}");
            println!("License: {repo}/blob/main/LICENSE");
            println!("Additional terms: {repo}/blob/main/NOTICE.md");
            println!("Name and logo: {repo}/blob/main/TRADEMARKS.md");
        }
        return;
    }
    if args.first().map(|s| s.as_str()) == Some("font") {
        process::exit(cmd_font(&args[1..]));
    }
    if args.is_empty() {
        let home = match client::home_from_env_or_flag(home_flag) {
            Ok(h) => h,
            Err(e) => fail(&e.to_string()),
        };
        match ui::run(&home) {
            Ok(code) => process::exit(code),
            Err(e) => fail(&e.to_string()),
        }
    }
    let home = match client::home_from_env_or_flag(home_flag) {
        Ok(h) => h,
        Err(e) => fail(&e.to_string()),
    };
    let cmd = args[0].as_str();
    let rest = &args[1..];
    let code = match cmd {
        "daemon" => cmd_daemon(&home, rest),
        "start" => cmd_start(&home, rest),
        "list" | "ls" => cmd_list(&home, rest),
        "read" => cmd_read(&home, rest),
        "send" => cmd_send(&home, rest),
        "attach" => cmd_attach(&home, rest),
        "screen" => cmd_screen(&home, rest),
        "rename" => cmd_rename(&home, rest),
        "stop" => cmd_stop(&home, rest),
        "close" | "prune" => cmd_close(&home, cmd, rest),
        "wait" => cmd_wait(&home, rest),
        "whoami" => cmd_whoami(&home),
        "status" => cmd_status(&home, rest),
        "msg" => cmd_msg(&home, rest),
        "hook" => cmd_hook(&home, rest),
        "agents" => cmd_agents(rest),
        "guide" => cmd_guide(rest),
        "ping" => cmd_ping(&home),
        "info" => cmd_info(&home, rest),
        "resume" => cmd_resume(&home, rest),
        "doctor" => doctor::run(&home),
        "completions" => cmd_completions(rest),
        other => {
            eprintln!("namvan: unknown command '{other}'");
            print_help();
            2
        }
    };
    process::exit(code);
}

fn fail(msg: &str) -> ! {
    eprintln!("namvan: {msg}");
    process::exit(1);
}

fn print_help() {
    print!(
        "\
namvan — local PTY sessions that can message each other

Usage:
  namvan [--home DIR]              Open the full-screen UI
  namvan [--home DIR] <command> [args]
  namvan -V                        Print just the version
  namvan --version | namvan about  Show version, copyright and license terms

Daemon:
  daemon start [--foreground]   Start the background daemon
  daemon stop                   Stop the daemon and its sessions
  daemon status                 Show whether the daemon is running
  ping                          Check daemon liveness

Sessions:
  start [--private] [--name N] [--parent P] [--cwd D] [--cols C] [--rows R] -- CMD...
                                --private keeps this session and its children out of saved state
  list [--json]                 List sessions, state, status, and exit code
  info NAME [--json]            Show one session
  read NAME [--bytes N] [--follow]
  send NAME [--no-enter] [--stdin] [--] TEXT...
  attach NAME                   Attach; detach with Ctrl-\\
  screen NAME                   Print the current terminal screen
  rename NAME NEW               Rename a session
  stop NAME [--force]           Stop a session
  close NAME                    Remove an exited session from the list
  prune                         Remove exited sessions except agent conversations
  font                          OpenMono Nerd install notes
  font install                  Download and install OpenMono Nerd for this user
  wait NAME [--timeout MS] [--until STATUS]
                                Wait until a session exits, or reaches a status
  guide                         Print the agent collaboration guide
  guide install|uninstall       Install or remove the guide for local agents
  agents setup|status|uninstall Opt-in Claude Code, Codex, and pi status setup
  hook claude|codex|pi          Record an agent hook event for this session
  resume NAME                   Resume a saved Claude Code, Codex, or pi conversation
  doctor                        Check the local install
  completions bash|zsh          Print a shell completion script

Inside a session (NAMVAN_SESSION is set):
  whoami                        Print this session and its parent
  status working|waiting|idle|done
  msg send TO [--from F] [--input] [--safe] [--force] [--] TEXT...
  msg recv [--session S] [--wait] [--timeout MS]

Environment:
  NAMVAN_HOME                 Runtime directory (default: ~/.namvan)
  NAMVAN_SESSION              Session name at launch (see whoami for current names)
  NAMVAN_SESSION_ID           Live session identity, unchanged by rename
  NAMVAN_PARENT               Parent session name at launch, if any
  NAMVAN_SOCK                 Daemon socket path
  NAMVAN_SCROLLBACK_BYTES     Raw output kept per session (default 524288)
  NAMVAN_SCROLLBACK_LINES     Terminal history lines (default 2000)
  NAMVAN_SCROLLBACK_LINE_BYTES  Terminal history byte budget (default 4194304)
"
    );
}

fn cmd_daemon(home: &Path, args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("namvan: daemon start|stop|status");
        return 2;
    }
    match args[0].as_str() {
        "start" => {
            let foreground = args.iter().any(|a| a == "--foreground");
            if foreground {
                if let Err(e) = client::start_daemon_foreground(home) {
                    eprintln!("namvan: {e}");
                    return 1;
                }
                0
            } else if client::daemon_running(home) {
                println!("daemon already running");
                0
            } else if let Err(e) = client::ensure_daemon(home) {
                eprintln!("namvan: {e}");
                1
            } else {
                println!("daemon started");
                0
            }
        }
        "stop" => match client::stop_daemon(home) {
            Ok(()) => {
                println!("daemon stopped");
                0
            }
            Err(e) => {
                eprintln!("namvan: {e}");
                1
            }
        },
        "status" => {
            if client::daemon_running(home) {
                match Conn::connect(home).and_then(|mut c| c.request(proto::req(0, "ping"))) {
                    Ok(resp) => {
                        show_state_warning(&resp);
                        let pid = resp.get("pid").and_then(Value::as_i64).unwrap_or(0);
                        let n = resp.get("sessions").and_then(Value::as_i64).unwrap_or(0);
                        println!("running pid={pid} sessions={n}");
                        0
                    }
                    Err(e) => {
                        eprintln!("namvan: {e}");
                        1
                    }
                }
            } else {
                println!("not running");
                1
            }
        }
        _ => {
            eprintln!("namvan: daemon start|stop|status");
            2
        }
    }
}

fn show_state_warning(resp: &Value) {
    if let Some(warning) = resp.get("state_warning").and_then(Value::as_str) {
        eprintln!("namvan: {warning}");
    }
}

fn with_conn(home: &Path) -> Result<Conn, i32> {
    if let Err(e) = client::ensure_daemon(home) {
        eprintln!("namvan: {e}");
        return Err(1);
    }
    Conn::connect(home).map_err(|e| {
        eprintln!("namvan: {e}");
        1
    })
}

fn cmd_start(home: &Path, args: &[String]) -> i32 {
    let mut name: Option<String> = None;
    let mut parent = client::current_session();
    let mut private = false;
    let mut cwd: Option<String> = env::current_dir().ok().map(|p| p.display().to_string());
    let mut cols: i64 = 80;
    let mut rows: i64 = 24;
    let mut i = 0;
    let mut cmd: Vec<String> = Vec::new();
    while i < args.len() {
        match args[i].as_str() {
            "--" => {
                cmd.extend(args[i + 1..].iter().cloned());
                break;
            }
            "--name" => {
                i += 1;
                name = args.get(i).cloned();
            }
            "--parent" => {
                i += 1;
                parent = args.get(i).cloned().map(Value::String);
            }
            "--no-parent" => parent = None,
            "--private" => private = true,
            "--cwd" => {
                i += 1;
                cwd = args.get(i).cloned();
            }
            "--cols" => {
                i += 1;
                cols = args.get(i).and_then(|s| s.parse().ok()).unwrap_or(80);
            }
            "--rows" => {
                i += 1;
                rows = args.get(i).and_then(|s| s.parse().ok()).unwrap_or(24);
            }
            other if other.starts_with('-') => {
                eprintln!("namvan: unknown start option {other}");
                return 2;
            }
            _ => {
                cmd.extend(args[i..].iter().cloned());
                break;
            }
        }
        i += 1;
    }
    if cmd.is_empty() {
        eprintln!("namvan: start requires a command");
        return 2;
    }
    let mut conn = match with_conn(home) {
        Ok(c) => c,
        Err(c) => return c,
    };
    let mut req = proto::req(0, "start");
    req.set("private", json::b(private));
    if let Some(n) = name {
        req.set("name", json::s(&n));
    }
    if let Some(p) = parent {
        req.set("parent", p);
    }
    if let Some(d) = cwd {
        req.set("cwd", json::s(&d));
    }
    req.set("cols", json::n(cols));
    req.set("rows", json::n(rows));
    req.set(
        "cmd",
        Value::Array(cmd.into_iter().map(|s| json::s(&s)).collect()),
    );
    match conn.request(req) {
        Ok(resp) => {
            if let Err(e) = client::expect_ok(&resp) {
                eprintln!("namvan: {e}");
                return 1;
            }
            show_state_warning(&resp);
            if let Some(session) = resp.get("session") {
                let n = session.get("name").and_then(Value::as_str).unwrap_or("?");
                let pid = session.get("pid").and_then(Value::as_i64).unwrap_or(0);
                println!("{n} pid={pid}");
            }
            0
        }
        Err(e) => {
            eprintln!("namvan: {e}");
            1
        }
    }
}

fn cmd_list(home: &Path, args: &[String]) -> i32 {
    let json_out = args.iter().any(|a| a == "--json");
    let mut conn = match with_conn(home) {
        Ok(c) => c,
        Err(c) => return c,
    };
    match conn.request(proto::req(0, "list")) {
        Ok(resp) => {
            show_state_warning(&resp);
            if let Err(e) = client::expect_ok(&resp) {
                eprintln!("namvan: {e}");
                return 1;
            }
            if json_out {
                println!("{}", resp.stringify());
                return 0;
            }
            println!(
                "{:<16} {:<8} {:<8} {:<8} {:<6} {:<12} CMD",
                "NAME", "PID", "STATE", "STATUS", "EXIT", "PARENT"
            );
            if let Some(sessions) = resp.get("sessions").and_then(Value::as_array) {
                for s in sessions {
                    print_session_row(s);
                }
            }
            0
        }
        Err(e) => {
            eprintln!("namvan: {e}");
            1
        }
    }
}

fn print_session_row(s: &Value) {
    let name = s.get("name").and_then(Value::as_str).unwrap_or("?");
    let pid = s.get("pid").and_then(Value::as_i64).unwrap_or(0);
    let state = s.get("state").and_then(Value::as_str).unwrap_or("?");
    let status = s.get("status").and_then(Value::as_str).unwrap_or("?");
    let exit = match s.get("exit_code") {
        Some(v) if v.is_null() => "-".to_string(),
        Some(v) => v
            .as_i64()
            .map(|n| n.to_string())
            .unwrap_or_else(|| "-".into()),
        None => "-".into(),
    };
    let parent = match s.get("parent") {
        Some(v) if v.is_null() => "-".to_string(),
        Some(v) => v.as_str().unwrap_or("-").to_string(),
        None => "-".into(),
    };
    let cmd = s
        .get("cmd")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    let cancelled = s
        .get("cancelled_input")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let notice = if cancelled > 0 {
        format!(" [cancelled input: {cancelled}]")
    } else {
        String::new()
    };
    println!(
        "{:<16} {:<8} {:<8} {:<8} {:<6} {:<12} {}{}",
        name, pid, state, status, exit, parent, cmd, notice
    );
}

fn cmd_info(home: &Path, args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("namvan: info NAME [--json]");
        return 2;
    }
    let json_out = args.iter().any(|a| a == "--json");
    let mut conn = match with_conn(home) {
        Ok(c) => c,
        Err(c) => return c,
    };
    let mut req = proto::req(0, "info");
    req.set("name", json::s(&args[0]));
    match conn.request(req) {
        Ok(resp) => {
            if let Err(e) = client::expect_ok(&resp) {
                eprintln!("namvan: {e}");
                return 1;
            }
            if json_out {
                println!("{}", resp.stringify());
            } else if let Some(s) = resp.get("session") {
                print_session_row(s);
            }
            0
        }
        Err(e) => {
            eprintln!("namvan: {e}");
            1
        }
    }
}

fn cmd_read(home: &Path, args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("namvan: read NAME [--bytes N] [--follow]");
        return 2;
    }
    let name = args[0].clone();
    let mut bytes: i64 = crate::limits::SCROLLBACK_BYTES as i64;
    let mut follow = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--follow" => follow = true,
            "--bytes" => {
                i += 1;
                bytes = args.get(i).and_then(|s| s.parse().ok()).unwrap_or(bytes);
            }
            other => {
                eprintln!("namvan: unknown read option {other}");
                return 2;
            }
        }
        i += 1;
    }
    if follow {
        return match client::follow(home, &name) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("namvan: {e}");
                1
            }
        };
    }
    let mut conn = match with_conn(home) {
        Ok(c) => c,
        Err(c) => return c,
    };
    let mut req = proto::req(0, "read");
    req.set("name", json::s(&name));
    req.set("max_bytes", json::n(bytes));
    match conn.request(req) {
        Ok(resp) => {
            if let Err(e) = client::expect_ok(&resp) {
                eprintln!("namvan: {e}");
                return 1;
            }
            match client::decode_data(&resp) {
                Ok(data) => {
                    let _ = io::stdout().write_all(&data);
                    0
                }
                Err(e) => {
                    eprintln!("namvan: {e}");
                    1
                }
            }
        }
        Err(e) => {
            eprintln!("namvan: {e}");
            1
        }
    }
}

fn cmd_send(home: &Path, args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("namvan: send NAME [--no-enter] [--stdin] [--] TEXT...");
        return 2;
    }
    let name = args[0].clone();
    let mut no_enter = false;
    let mut stdin = false;
    let mut text: Vec<String> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--no-enter" => no_enter = true,
            "--stdin" => stdin = true,
            "--" => {
                text.extend(args[i + 1..].iter().cloned());
                break;
            }
            other if other.starts_with('-') && text.is_empty() => {
                eprintln!("namvan: unknown send option {other}");
                return 2;
            }
            _ => text.push(args[i].clone()),
        }
        i += 1;
    }
    let mut data = if stdin {
        let mut buf = Vec::new();
        if io::stdin().read_to_end(&mut buf).is_err() {
            eprintln!("namvan: failed to read stdin");
            return 1;
        }
        buf
    } else {
        text.join(" ").into_bytes()
    };
    if !no_enter && !data.ends_with(b"\n") {
        data.push(b'\n');
    }
    let mut conn = match with_conn(home) {
        Ok(c) => c,
        Err(c) => return c,
    };
    let mut req = proto::req(0, "send");
    req.set("name", json::s(&name));
    if no_enter {
        req.set("raw", json::b(true));
    }
    req.set("data_b64", json::s(&crate::b64::encode(&data)));
    match conn.request(req) {
        Ok(resp) => {
            if let Err(e) = client::expect_ok(&resp) {
                eprintln!("namvan: {e}");
                return 1;
            }
            0
        }
        Err(e) => {
            eprintln!("namvan: {e}");
            1
        }
    }
}

fn cmd_screen(home: &Path, args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("namvan: screen NAME");
        return 2;
    }
    let mut conn = match with_conn(home) {
        Ok(c) => c,
        Err(c) => return c,
    };
    let mut req = proto::req(0, "screen");
    req.set("name", crate::json::s(&args[0]));
    match conn.request(req) {
        Ok(resp) => {
            if let Err(e) = client::expect_ok(&resp) {
                eprintln!("namvan: {e}");
                return 1;
            }
            if let Some(text) = resp.get("text").and_then(Value::as_str) {
                print!("{text}");
            }
            0
        }
        Err(e) => {
            eprintln!("namvan: {e}");
            1
        }
    }
}

fn cmd_rename(home: &Path, args: &[String]) -> i32 {
    if args.len() < 2 {
        eprintln!("namvan: rename NAME NEW");
        return 2;
    }
    let mut conn = match with_conn(home) {
        Ok(c) => c,
        Err(c) => return c,
    };
    let mut req = proto::req(0, "rename");
    req.set("name", crate::json::s(&args[0]));
    req.set("new_name", crate::json::s(&args[1]));
    match conn.request(req) {
        Ok(resp) => {
            show_state_warning(&resp);
            if let Err(e) = client::expect_ok(&resp) {
                eprintln!("namvan: {e}");
                return 1;
            }
            0
        }
        Err(e) => {
            eprintln!("namvan: {e}");
            1
        }
    }
}

fn cmd_attach(home: &Path, args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("namvan: attach NAME");
        return 2;
    }
    match client::attach(home, &args[0]) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("namvan: {e}");
            1
        }
    }
}

fn cmd_stop(home: &Path, args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("namvan: stop NAME [--force]");
        return 2;
    }
    let force = args.iter().any(|a| a == "--force");
    let mut conn = match with_conn(home) {
        Ok(c) => c,
        Err(c) => return c,
    };
    let mut req = proto::req(0, "stop");
    req.set("name", json::s(&args[0]));
    req.set("force", json::b(force));
    match conn.request(req) {
        Ok(resp) => {
            if let Err(e) = client::expect_ok(&resp) {
                eprintln!("namvan: {e}");
                return 1;
            }
            0
        }
        Err(e) => {
            eprintln!("namvan: {e}");
            1
        }
    }
}

fn cmd_close(home: &Path, op: &str, args: &[String]) -> i32 {
    let mut req = proto::req(0, op);
    match (op, args) {
        ("close", [name]) => req.set("name", json::s(name)),
        ("prune", []) => {}
        _ => {
            eprintln!("usage: namvan close NAME | namvan prune");
            return 2;
        }
    }
    let mut conn = match with_conn(home) {
        Ok(c) => c,
        Err(c) => return c,
    };
    match conn.request(req) {
        Ok(resp) => {
            if let Err(e) = client::expect_ok(&resp) {
                eprintln!("namvan: {e}");
                return 1;
            }
            show_state_warning(&resp);
            if let Some(n) = resp.get("removed").and_then(Value::as_i64) {
                println!("removed {n}");
            }
            0
        }
        Err(e) => {
            eprintln!("namvan: {e}");
            1
        }
    }
}

fn cmd_font(args: &[String]) -> i32 {
    if args.first().map(|s| s.as_str()) == Some("install") {
        return install_openmono();
    }
    print_font_help();
    0
}

fn print_font_help() {
    print!(
        "\
namvan is drawn for OpenMono Nerd, the terminal build where every glyph is one cell.
A terminal UI cannot change the terminal font. Install the font, then select
\"OpenMono Nerd\" in the terminal. Plain OpenMono draws some symbols two cells wide.

Official download (SIL OFL 1.1):
  https://github.com/anomalyco/openmono/releases/download/v1.002/OpenMonoNerd-1.002.zip

Optional helper, which downloads that zip and does not bundle the font in namvan:
  namvan font install

Linux user fonts: ~/.local/share/fonts/OpenMonoNerd
macOS user fonts: ~/Library/Fonts

Ghostty, in ~/.config/ghostty/config:
  font-family = OpenMono Nerd

kitty, in ~/.config/kitty/kitty.conf:
  font_family      OpenMono Nerd
  bold_font        OpenMono Nerd
  italic_font      OpenMono Nerd
  bold_italic_font OpenMono Nerd

WezTerm, in ~/.wezterm.lua:
  config.font = wezterm.font(\"OpenMono Nerd\")

Alacritty, in ~/.config/alacritty/alacritty.toml:
  [font]
  normal = {{ family = \"OpenMono Nerd\", style = \"Regular\" }}
  bold = {{ family = \"OpenMono Nerd\", style = \"Bold\" }}
  italic = {{ family = \"OpenMono Nerd\", style = \"Italic\" }}
  bold_italic = {{ family = \"OpenMono Nerd\", style = \"Bold Italic\" }}

iTerm2: Settings > Profiles > Text > Font, then choose OpenMono Nerd.

The default UI uses a safe Unicode status set. For the Nerd icon set, put
icons=nerd in $NAMVAN_HOME/config, or switch icons in the settings panel.
"
    );
}

fn install_openmono() -> i32 {
    let url =
        "https://github.com/anomalyco/openmono/releases/download/v1.002/OpenMonoNerd-1.002.zip";
    let home = match std::env::var_os("HOME") {
        Some(home) => PathBuf::from(home),
        None => {
            eprintln!("namvan: HOME is not set");
            return 1;
        }
    };
    let dest = if cfg!(target_os = "macos") {
        home.join("Library/Fonts")
    } else {
        home.join(".local/share/fonts/OpenMonoNerd")
    };
    if let Err(e) = fs::create_dir_all(&dest) {
        eprintln!("namvan: {e}");
        return 1;
    }
    use std::os::unix::fs::DirBuilderExt;
    let dir = env::temp_dir().join(format!("namvan-openmono-{}", process::id()));
    if let Err(e) = fs::DirBuilder::new().mode(0o700).create(&dir) {
        eprintln!("namvan: {e}");
        return 1;
    }
    let code = fetch_openmono(url, &dir, &dest);
    if let Err(e) = fs::remove_dir_all(&dir) {
        eprintln!("namvan: could not remove {}: {e}", dir.display());
    }
    code
}

fn fetch_openmono(url: &str, dir: &Path, dest: &Path) -> i32 {
    let tmp = dir.join("font.zip");
    let unpacked = dir.join("unpacked");
    let curl = std::process::Command::new("curl")
        .args(["-fsSL", "-o"])
        .arg(&tmp)
        .arg(url)
        .status();
    match curl {
        Ok(status) if status.success() => {}
        _ => {
            eprintln!("namvan: could not download OpenMono Nerd with curl");
            eprintln!("download {url} and install the fonts yourself");
            return 1;
        }
    }
    let unzip = std::process::Command::new("unzip")
        .args(["-o", "-q"])
        .arg(&tmp)
        .arg("-d")
        .arg(&unpacked)
        .status();
    match unzip {
        Ok(status) if status.success() => {}
        _ => {
            eprintln!("namvan: could not unpack OpenMono Nerd with unzip");
            return 1;
        }
    }
    let mut copied = 0usize;
    if let Err(e) = copy_fonts(&unpacked, dest, &mut copied) {
        eprintln!("namvan: {e}");
        return 1;
    }
    if copied == 0 {
        eprintln!("namvan: the OpenMono Nerd archive contained no font files");
        return 1;
    }
    if cfg!(not(target_os = "macos")) {
        let _ = std::process::Command::new("fc-cache")
            .arg("-f")
            .arg(dest)
            .status();
    }
    println!(
        "installed {copied} OpenMono Nerd files in {}",
        dest.display()
    );
    println!("select the font family \"OpenMono Nerd\" in your terminal");
    0
}

fn copy_fonts(from: &Path, dest: &Path, copied: &mut usize) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_fonts(&path, dest, copied)?;
            continue;
        }
        if !kind.is_file() {
            continue;
        }
        let name = entry.file_name();
        let lossy = name.to_string_lossy();
        if lossy.ends_with(".ttf") || lossy.ends_with(".otf") {
            fs::copy(&path, dest.join(&name))?;
            *copied += 1;
        }
    }
    Ok(())
}

fn cmd_wait(home: &Path, args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("namvan: wait NAME [--timeout MS] [--until STATUS]");
        return 2;
    }
    let name = args[0].clone();
    let mut timeout_ms: u64 = 30_000;
    let mut until: Option<String> = None;
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--timeout" {
            i += 1;
            timeout_ms = args
                .get(i)
                .and_then(|s| s.parse().ok())
                .unwrap_or(timeout_ms);
        } else if args[i] == "--until" {
            i += 1;
            until = args.get(i).cloned();
        }
        i += 1;
    }
    // Register once on the original session, even if it is later renamed.
    let mut conn = match with_conn(home) {
        Ok(c) => c,
        Err(c) => return c,
    };
    let _ = conn.set_timeout(Some(std::time::Duration::from_millis(
        timeout_ms.saturating_add(2000),
    )));
    let mut req = proto::req(
        0,
        if until.is_some() {
            "wait_status"
        } else {
            "wait_exit"
        },
    );
    req.set("name", json::s(&name));
    req.set("timeout_ms", json::n(timeout_ms as i64));
    if let Some(status) = &until {
        req.set("status", json::s(status));
    }
    match conn.request(req) {
        Ok(resp) => {
            if let Err(e) = client::expect_ok(&resp) {
                eprintln!("namvan: {e}");
                return 1;
            }
            if let Some(status) = until {
                println!("{status}");
            } else {
                let code = resp.get("exit_code").and_then(Value::as_i64).unwrap_or(1);
                println!("{code}");
            }
            0
        }
        Err(e) => {
            eprintln!("namvan: {e}");
            1
        }
    }
}

fn cmd_whoami(home: &Path) -> i32 {
    let Some(session) = client::current_session() else {
        eprintln!("namvan: not inside a session");
        return 1;
    };
    let mut req = proto::req(0, "info");
    req.set("name", session);
    let resp = Conn::connect(home)
        .and_then(|mut c| c.request(req))
        .unwrap_or_else(|e| fail(&e.to_string()));
    if let Err(e) = client::expect_ok(&resp) {
        fail(&e);
    }
    let info = resp.get("session");
    let field = |key: &str| {
        info.and_then(|v| v.get(key))
            .and_then(Value::as_str)
            .unwrap_or("-")
    };
    println!(
        "session={} parent={} sock={}",
        field("name"),
        field("parent"),
        paths::socket_path(home).display()
    );
    0
}

fn cmd_status(home: &Path, args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("namvan: status working|waiting|idle|done");
        return 2;
    }
    let session = match client::current_session() {
        Some(s) => s,
        None => {
            eprintln!("namvan: status must be run inside a session");
            return 1;
        }
    };
    let mut conn = match with_conn(home) {
        Ok(c) => c,
        Err(c) => return c,
    };
    let mut req = proto::req(0, "status");
    req.set("session", session);
    req.set("state", json::s(&args[0]));
    match conn.request(req) {
        Ok(resp) => {
            if let Err(e) = client::expect_ok(&resp) {
                eprintln!("namvan: {e}");
                return 1;
            }
            0
        }
        Err(e) => {
            eprintln!("namvan: {e}");
            1
        }
    }
}

fn cmd_msg(home: &Path, args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("namvan: msg send|recv");
        return 2;
    }
    match args[0].as_str() {
        "send" => cmd_msg_send(home, &args[1..]),
        "recv" => cmd_msg_recv(home, &args[1..]),
        _ => {
            eprintln!("namvan: msg send|recv");
            2
        }
    }
}

fn cmd_msg_send(home: &Path, args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("namvan: msg send TO [--from F] [--input] [--] TEXT...");
        return 2;
    }
    let to = args[0].clone();
    let mut from = client::current_session().unwrap_or_else(|| json::s("cli"));
    let mut input = false;
    let mut safe = false;
    let mut force = false;
    let mut text: Vec<String> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--from" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    from = json::s(v);
                }
            }
            "--input" => input = true,
            "--safe" => {
                input = true;
                safe = true;
            }
            "--force" => force = true,
            "--" => {
                text.extend(args[i + 1..].iter().cloned());
                break;
            }
            _ => text.push(args[i].clone()),
        }
        i += 1;
    }
    if text.is_empty() {
        eprintln!("namvan: message body required");
        return 2;
    }
    let mut conn = match with_conn(home) {
        Ok(c) => c,
        Err(c) => return c,
    };
    let mut req = proto::req(0, "msg_send");
    req.set("from", from);
    req.set("to", json::s(&to));
    req.set("body", json::s(&text.join(" ")));
    req.set("deliver", json::s(if input { "input" } else { "mailbox" }));
    if input && (safe || !force) {
        req.set("safe", json::b(true));
    }
    match conn.request(req) {
        Ok(resp) => {
            if let Err(e) = client::expect_ok(&resp) {
                eprintln!("namvan: {e}");
                return 1;
            }
            0
        }
        Err(e) => {
            eprintln!("namvan: {e}");
            1
        }
    }
}

fn cmd_msg_recv(home: &Path, args: &[String]) -> i32 {
    let mut session = client::current_session();
    let mut wait = false;
    let mut timeout_ms: i64 = 30_000;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--session" => {
                i += 1;
                session = args.get(i).cloned().map(Value::String);
            }
            "--wait" => wait = true,
            "--timeout" => {
                i += 1;
                timeout_ms = args
                    .get(i)
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(timeout_ms);
            }
            other => {
                eprintln!("namvan: unknown recv option {other}");
                return 2;
            }
        }
        i += 1;
    }
    let Some(session) = session else {
        eprintln!("namvan: msg recv needs --session or NAMVAN_SESSION");
        return 1;
    };
    let mut conn = match with_conn(home) {
        Ok(c) => c,
        Err(c) => return c,
    };
    if wait {
        let _ = conn.set_timeout(Some(std::time::Duration::from_millis(
            (timeout_ms as u64).saturating_add(2000),
        )));
    }
    let mut req = proto::req(0, "msg_recv");
    req.set("session", session);
    req.set("wait_ms", json::n(if wait { timeout_ms } else { 0 }));
    match conn.request(req) {
        Ok(resp) => {
            if let Err(e) = client::expect_ok(&resp) {
                eprintln!("namvan: {e}");
                return 1;
            }
            match resp.get("message") {
                Some(v) if !v.is_null() => {
                    println!("{}", v.stringify());
                    0
                }
                _ => 1,
            }
        }
        Err(e) => {
            eprintln!("namvan: {e}");
            1
        }
    }
}

fn cmd_hook(home: &Path, args: &[String]) -> i32 {
    let Some(agent) = args.first().map(|s| s.as_str()) else {
        eprintln!("namvan: hook claude|codex|pi");
        return 2;
    };
    if agent != "claude" && agent != "codex" && agent != "pi" {
        eprintln!("namvan: hook claude|codex|pi");
        return 2;
    }
    let mut raw = String::new();
    // pi.exec passes the payload as an argument and may leave stdin open.
    if let Some(payload) = args.get(1) {
        raw = payload.clone();
    } else {
        let _ = io::stdin().read_to_string(&mut raw);
    }
    let Ok(payload) = agents::parse_payload(raw.trim()) else {
        return 0;
    };
    let Some(status) = agents::status_from_payload(agent, &payload) else {
        return 0;
    };
    let Some(session) = client::current_session() else {
        return 0;
    };
    if !client::daemon_running(home) {
        return 0;
    }
    let mut conn = match Conn::connect(home) {
        Ok(c) => c,
        Err(_) => return 0,
    };
    let mut req = proto::req(0, "status");
    req.set("session", session);
    req.set("state", json::s(status));
    req.set("source", json::s("hook"));
    if matches!(
        agents::event_name(&payload),
        "SessionStart" | "session_start"
    ) {
        req.set("initial", json::b(true));
    }
    if agent == "codex" {
        // Codex runs hooks in their own POSIX sessions. The launcher belongs
        // to the PTY for local runs, but not for a shared app server.
        let parent = unsafe { libc::getppid() };
        let sid = unsafe { libc::getsid(parent) };
        if parent <= 1 || sid <= 0 {
            return 0;
        }
        req.set("hook_sid", json::n(sid as i64));
        if let Some(cwd) = payload.get("cwd").and_then(Value::as_str) {
            req.set("cwd", json::s(cwd));
        }
    }
    if let Some(id) = payload.get("session_id").and_then(Value::as_str) {
        req.set("agent_session", json::s(id));
    }
    req.set("agent", json::s(agent));
    let _ = conn.request(req);
    0
}

fn cmd_resume(home: &Path, args: &[String]) -> i32 {
    let Some(name) = args.first() else {
        eprintln!("namvan: resume NAME");
        return 2;
    };
    let mut conn = match with_conn(home) {
        Ok(c) => c,
        Err(c) => return c,
    };
    let mut req = proto::req(0, "resume");
    req.set("name", json::s(name));
    match conn.request(req) {
        Ok(resp) => {
            if let Err(e) = client::expect_ok(&resp) {
                eprintln!("namvan: {e}");
                return 1;
            }
            show_state_warning(&resp);
            println!("resumed {name}");
            0
        }
        Err(e) => {
            eprintln!("namvan: {e}");
            1
        }
    }
}

fn cmd_completions(args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("bash") => {
            print!("{}", completions::bash());
            0
        }
        Some("zsh") => {
            print!("{}", completions::zsh());
            0
        }
        _ => {
            eprintln!("namvan: completions bash|zsh");
            2
        }
    }
}

fn cmd_agents(args: &[String]) -> i32 {
    let action = args.first().map(|s| s.as_str()).unwrap_or("status");
    let result = match action {
        "setup" => {
            let bin = env::current_exe().unwrap_or_else(|_| PathBuf::from("namvan"));
            agents::setup::setup(&bin)
        }
        "uninstall" => agents::setup::uninstall(),
        "status" => agents::setup::status(),
        _ => {
            eprintln!("namvan: agents setup|status|uninstall");
            return 2;
        }
    };
    match result {
        Ok(text) => {
            print!("{text}");
            0
        }
        Err(e) => {
            eprintln!("namvan: {e}");
            1
        }
    }
}

fn cmd_guide(args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        None | Some("print") => {
            guide::print_guide();
            0
        }
        Some("install") => match install_guide() {
            Ok(text) => {
                print!("{text}");
                0
            }
            Err(e) => {
                eprintln!("namvan: {e}");
                1
            }
        },
        Some("uninstall") => match uninstall_guide() {
            Ok(text) => {
                print!("{text}");
                0
            }
            Err(e) => {
                eprintln!("namvan: {e}");
                1
            }
        },
        Some(_) => {
            eprintln!("namvan: guide [print|install|uninstall]");
            2
        }
    }
}

fn guide_paths() -> io::Result<Vec<PathBuf>> {
    let home =
        env::var("HOME").map_err(|_| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
    let home = PathBuf::from(home);
    let mut paths = Vec::new();
    if agents::setup::on_path("claude") {
        paths.push(
            home.join(".claude")
                .join("skills")
                .join("namvan")
                .join("SKILL.md"),
        );
    }
    // Pi and Codex both load the shared Agent Skills directory.
    if agents::setup::on_path("pi") || agents::setup::on_path("codex") {
        paths.push(
            home.join(".agents")
                .join("skills")
                .join("namvan")
                .join("SKILL.md"),
        );
    }
    Ok(paths)
}

fn all_guide_paths() -> io::Result<Vec<PathBuf>> {
    let home =
        env::var("HOME").map_err(|_| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
    let home = PathBuf::from(home);
    Ok(vec![
        home.join(".claude")
            .join("skills")
            .join("namvan")
            .join("SKILL.md"),
        home.join(".agents")
            .join("skills")
            .join("namvan")
            .join("SKILL.md"),
    ])
}

fn legacy_codex_skill() -> io::Result<PathBuf> {
    let home =
        env::var("HOME").map_err(|_| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
    Ok(PathBuf::from(home)
        .join(".codex")
        .join("skills")
        .join("namvan")
        .join("SKILL.md"))
}

fn install_guide() -> io::Result<String> {
    let mut report = String::new();
    let paths = guide_paths()?;
    if paths.is_empty() {
        report.push_str("no supported agent is installed\n");
        return Ok(report);
    }
    for path in paths {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        if path.try_exists()? {
            let current = fs::read(&path)?;
            if current == guide::GUIDE.as_bytes() {
                report.push_str(&format!("already installed {}\n", path.display()));
                continue;
            }
            persist::backup(&path, &current)?;
        }
        fs::write(&path, guide::GUIDE)?;
        report.push_str(&format!("installed {}\n", path.display()));
    }
    Ok(report)
}

fn uninstall_guide() -> io::Result<String> {
    let mut report = String::new();
    let mut paths = all_guide_paths()?;
    paths.push(legacy_codex_skill()?);
    for path in paths {
        if path.exists() {
            let text = fs::read_to_string(&path).unwrap_or_default();
            if text == guide::GUIDE {
                fs::remove_file(&path)?;
                report.push_str(&format!("removed {}\n", path.display()));
            } else {
                report.push_str(&format!("left {} because it was edited\n", path.display()));
            }
        }
    }
    Ok(report)
}

fn cmd_ping(home: &Path) -> i32 {
    let mut conn = match with_conn(home) {
        Ok(c) => c,
        Err(c) => return c,
    };
    match conn.request(proto::req(0, "ping")) {
        Ok(resp) => {
            if let Err(e) = client::expect_ok(&resp) {
                eprintln!("namvan: {e}");
                return 1;
            }
            let pid = resp.get("pid").and_then(Value::as_i64).unwrap_or(0);
            println!("ok pid={pid}");
            0
        }
        Err(e) => {
            eprintln!("namvan: {e}");
            1
        }
    }
}
