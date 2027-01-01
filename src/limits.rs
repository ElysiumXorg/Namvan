// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Hard caps that keep daemon memory bounded.

/// Default raw-byte scrollback retained for `read` and CLI attach replay.
pub const SCROLLBACK_BYTES: usize = 512 * 1024;

/// Default terminal history lines kept per session.
pub const SCROLLBACK_LINES: usize = 2000;

/// Default per-session terminal history byte budget.
/// Large enough for the default 2000 lines on a normal-width terminal.
pub const SCROLLBACK_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Per-client outbound queue. A stalled reader is disconnected past this.
pub const CLIENT_OUT_BYTES: usize = 2 * 1024 * 1024;

/// Per-client inbound reassembly buffer.
pub const CLIENT_IN_BYTES: usize = 4 * 1024 * 1024 + 16;

/// Largest single protocol frame payload.
pub const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Per-session bytes waiting to be written to the PTY master.
pub const PTY_IN_BYTES: usize = 64 * 1024;

/// Mailbox message count cap.
pub const MAILBOX_MAX_MSGS: usize = 32;

/// Mailbox total body bytes cap.
pub const MAILBOX_MAX_BYTES: usize = 32 * 1024;

/// Live sessions the daemon will hold at once.
pub const MAX_SESSIONS: usize = 32;

/// Live child sessions one parent may hold at once.
pub const MAX_CHILDREN: usize = 8;

/// Quiet time required before a safe input message is written.
pub const SAFE_INPUT_QUIET_MS: u64 = 700;

/// After a prompt is submitted to an agent, `wait --until idle` does not treat
/// the previous idle status as settled until the agent reports again or this
/// grace period ends.
pub const SUBMIT_IDLE_GRACE_MS: u64 = 2000;

/// Connected clients the daemon will hold at once.
pub const MAX_CLIENTS: usize = 32;

/// Session name length.
pub const MAX_NAME_LEN: usize = 64;

/// Single mailbox or send payload.
pub const MAX_BODY_BYTES: usize = 16 * 1024;

/// Read chunk from a PTY or socket.
pub const IO_CHUNK: usize = 8 * 1024;

pub fn scrollback_bytes() -> usize {
    env_usize(
        "NAMVAN_SCROLLBACK_BYTES",
        SCROLLBACK_BYTES,
        16 * 1024,
        8 * 1024 * 1024,
    )
}

pub fn scrollback_lines() -> usize {
    env_usize("NAMVAN_SCROLLBACK_LINES", SCROLLBACK_LINES, 100, 20_000)
}

pub fn scrollback_line_bytes() -> usize {
    env_usize(
        "NAMVAN_SCROLLBACK_LINE_BYTES",
        SCROLLBACK_LINE_BYTES,
        64 * 1024,
        8 * 1024 * 1024,
    )
}

fn env_usize(name: &str, default: usize, min: usize, max: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
        .clamp(min, max)
}
